//! Direct machine management over mutually authenticated gRPC.

use std::{fs, path::Path, process::Command, time::Duration};

use serde_json::{json, Value};
use tonic::transport::{Certificate, ClientTlsConfig, Endpoint, Identity, Server, ServerTlsConfig};
use tonic::{Request, Response, Status};
use x509_parser::parse_x509_certificate;

mod wire {
    tonic::include_proto!("nxf.v1");
}
use wire::file_change::Change;
use wire::machine_client::MachineClient;
use wire::machine_server::{Machine, MachineServer};
use wire::{
    EditRequest, FileChange, ReadRequest, Reply, RollbackRequest, StatusRequest, UpgradeRequest,
};

struct Agent;
const MAX_MESSAGE: usize = 16 * 1024 * 1024;

type Answer = Result<Response<Reply>, Status>;

fn credentials(ca: &Path, cert: &Path, key: &Path) -> Result<(Certificate, Identity), String> {
    let read = |file: &Path| fs::read(file).map_err(|e| format!("{}: {e}", file.display()));
    Ok((
        Certificate::from_pem(read(ca)?),
        Identity::from_pem(read(cert)?, read(key)?),
    ))
}

fn authorize<T>(request: &Request<T>, status_only: bool) -> Result<(), Status> {
    let chain = request
        .peer_certs()
        .ok_or_else(|| Status::unauthenticated("Client certificate required"))?;
    let leaf = chain
        .first()
        .ok_or_else(|| Status::unauthenticated("Missing client certificate"))?;
    let (_, cert) = parse_x509_certificate(leaf.as_ref())
        .map_err(|_| Status::unauthenticated("Invalid client certificate"))?;
    if !cert.validity().is_valid() {
        return Err(Status::unauthenticated(
            "Client certificate outside validity period",
        ));
    }
    let mut roles = cert.subject().iter_organizational_unit();
    match (roles.next().and_then(|v| v.as_str().ok()), roles.next()) {
        (Some("admin"), None) => Ok(()),
        (Some("reader"), None) if status_only => Ok(()),
        _ => Err(Status::permission_denied(
            "Certificate role does not allow this operation",
        )),
    }
}

async fn worker(request: Value) -> Answer {
    let status_only = request["op"] == "status";
    let output = tokio::task::spawn_blocking(move || {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        crate::process::feed(
            Command::new(exe)
                .arg("machine-request")
                .env(crate::env::SOCKET, ""),
            &request.to_string(),
        )
    })
    .await
    .map_err(|_| Status::internal("Machine worker stopped"))?
    .map_err(|_| Status::internal("Cannot start machine worker"))?;
    if !output.status.success() {
        if status_only {
            return Err(Status::failed_precondition("Machine status unavailable"));
        }
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(Status::failed_precondition(crate::process::tail(&error)));
    }
    Ok(Response::new(Reply {
        json: output.stdout,
    }))
}

#[tonic::async_trait]
impl Machine for Agent {
    async fn status(&self, request: Request<StatusRequest>) -> Answer {
        authorize(&request, true)?;
        worker(json!({"op":"status"})).await
    }

    async fn read(&self, request: Request<ReadRequest>) -> Answer {
        authorize(&request, false)?;
        worker(json!({"op":"read","secrets":request.into_inner().secrets})).await
    }

    async fn edit(&self, request: Request<EditRequest>) -> Answer {
        authorize(&request, false)?;
        let edit = request.into_inner();
        let mut files = Vec::new();
        for file in edit.files {
            let content = match file.change {
                Some(Change::Content(text)) => Some(text),
                Some(Change::Delete(_)) => None,
                None => return Err(Status::invalid_argument("File change missing")),
            };
            let mut item = json!({"path":file.path,"content":content});
            if let Some(sha) = file.sha {
                item["sha"] = Value::String(sha);
            }
            files.push(item);
        }
        worker(json!({"op":"edit","files":files,"force":edit.force})).await
    }

    async fn upgrade(&self, request: Request<UpgradeRequest>) -> Answer {
        authorize(&request, false)?;
        let upgrade = request.into_inner();
        worker(json!({"op":"upgrade","inputs":upgrade.inputs,"timeout":upgrade.timeout})).await
    }

    async fn rollback(&self, request: Request<RollbackRequest>) -> Answer {
        authorize(&request, false)?;
        worker(json!({"op":"rollback"})).await
    }
}

pub fn serve(listen: &str, ca: &Path, cert: &Path, key: &Path) -> Result<(), String> {
    let address = listen
        .parse()
        .map_err(|_| format!("Invalid listen address {listen}"))?;
    let (ca, identity) = credentials(ca, cert, key)?;
    let tls = ServerTlsConfig::new().identity(identity).client_ca_root(ca);
    tokio::runtime::Runtime::new()
        .map_err(|e| e.to_string())?
        .block_on(async {
            Server::builder()
                .tls_config(tls)
                .map_err(|e| format!("Server TLS error: {e}"))?
                .concurrency_limit_per_connection(8)
                .add_service(
                    MachineServer::new(Agent)
                        .max_decoding_message_size(MAX_MESSAGE)
                        .max_encoding_message_size(MAX_MESSAGE),
                )
                .serve(address)
                .await
                .map_err(|e| format!("Cannot serve {listen}: {e}"))
        })
}

fn change(file: &Value) -> Result<FileChange, String> {
    let change = match file.get("content") {
        Some(Value::String(text)) => Change::Content(text.clone()),
        Some(Value::Null) => Change::Delete(wire::Delete {}),
        _ => return Err("Missing or invalid file content".into()),
    };
    Ok(FileChange {
        path: file["path"].as_str().ok_or("Missing path")?.to_owned(),
        sha: serde_json::from_value(file["sha"].clone()).map_err(|e| e.to_string())?,
        change: Some(change),
    })
}

pub fn call(
    endpoint: &str,
    ca: &Path,
    cert: &Path,
    key: &Path,
    request: &Value,
) -> Result<Value, String> {
    if !endpoint.starts_with("https://") {
        return Err("Management endpoints require https://".into());
    }
    let (ca, identity) = credentials(ca, cert, key)?;
    let tls = ClientTlsConfig::new().ca_certificate(ca).identity(identity);
    let channel = Endpoint::from_shared(endpoint.to_owned())
        .map_err(|e| e.to_string())?
        .connect_timeout(Duration::from_secs(10))
        .tls_config(tls)
        .map_err(|e| format!("Client TLS error: {e}"))?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?
        .block_on(async {
            let connection = channel
                .connect()
                .await
                .map_err(|e| format!("Cannot reach {endpoint}: {e}"))?;
            let mut client = MachineClient::new(connection)
                .max_decoding_message_size(MAX_MESSAGE)
                .max_encoding_message_size(MAX_MESSAGE);
            let strings = |key: &str| {
                serde_json::from_value::<Vec<String>>(request[key].clone())
                    .map_err(|e| e.to_string())
            };
            let reply = match request["op"].as_str() {
                Some("status") => client.status(StatusRequest {}).await,
                Some("read") => {
                    client
                        .read(ReadRequest {
                            secrets: strings("secrets")?,
                        })
                        .await
                }
                Some("edit") => {
                    client
                        .edit(EditRequest {
                            files: request["files"]
                                .as_array()
                                .ok_or("Missing files")?
                                .iter()
                                .map(change)
                                .collect::<Result<_, _>>()?,
                            force: request["force"].as_bool().unwrap_or(false),
                        })
                        .await
                }
                Some("upgrade") => {
                    client
                        .upgrade(UpgradeRequest {
                            timeout: serde_json::from_value(request["timeout"].clone())
                                .map_err(|e| e.to_string())?,
                            inputs: strings("inputs")?,
                        })
                        .await
                }
                Some("rollback") => client.rollback(RollbackRequest {}).await,
                _ => return Err("Unknown management operation".into()),
            }
            .map_err(|e| format!("{}: {}", e.code(), e.message()))?;
            serde_json::from_slice(&reply.into_inner().json)
                .map_err(|e| format!("Invalid management response: {e}"))
        })
}
