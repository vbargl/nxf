//! Direct machine management over mutually authenticated gRPC.

use crate::platform::env;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::{fs, path::Path, time::Duration};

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
    EditRequest, Empty, FileChange, FleetUpgradeRequest, HoldRequest, ReadRequest, Reply,
    RollbackRequest, StatusRequest, UpgradeRequest,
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

fn authorize<T>(request: &Request<T>, status_only: bool) -> Result<bool, Status> {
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
        (Some("admin"), None) => Ok(true),
        (Some("reader"), None) if status_only => Ok(false),
        _ => Err(Status::permission_denied(
            "Certificate role does not allow this operation",
        )),
    }
}

use crate::machine::management::worker as execute;

/// A separate systemd unit owns the transaction even if it replaces the listener.
pub fn socket_worker() -> Result<bool, String> {
    let mut input = String::new();
    std::io::stdin()
        .take(MAX_MESSAGE as u64 + 1)
        .read_to_string(&mut input)
        .map_err(|e| e.to_string())?;
    if input.len() > MAX_MESSAGE {
        return Err("Request too large".into());
    }
    let (code, body) = match execute(&input) {
        Ok(data) => (0, data),
        Err(error) => (1, error.into_bytes()),
    };
    let mut out = std::io::stdout().lock();
    out.write_all(&[code])
        .and_then(|_| out.write_all(&body))
        .map_err(|e| e.to_string())?;
    Ok(true)
}

fn dispatch(input: &str) -> Result<Vec<u8>, String> {
    let Some(path) = env::var(env::API_SOCKET) else {
        return execute(input);
    };
    let mut socket = UnixStream::connect(path).map_err(|e| e.to_string())?;
    let mut code = [0];
    let mut body = Vec::new();
    socket
        .write_all(input.as_bytes())
        .and_then(|_| socket.shutdown(std::net::Shutdown::Write))
        .and_then(|_| socket.read_exact(&mut code))
        .and_then(|_| socket.take(MAX_MESSAGE as u64 + 1).read_to_end(&mut body))
        .map_err(|e| e.to_string())?;
    if code[0] != 0 {
        return Err(String::from_utf8_lossy(&body).into_owned());
    }
    Ok(body)
}

async fn worker(request: Value) -> Answer {
    let status_only = request["op"] == "status";
    let trial = !request["timeout"].is_null();
    let output = tokio::task::spawn_blocking(move || dispatch(&request.to_string()))
        .await
        .map_err(|_| Status::internal("Machine worker stopped"))?
        .map_err(|e| {
            Status::failed_precondition(if status_only {
                "Machine status unavailable".to_string()
            } else {
                e
            })
        })?;
    let mut reply = Response::new(Reply { json: output });
    if trial {
        let reboot = if crate::platform::nixos::reboot_required() {
            "yes"
        } else {
            "no"
        };
        reply.metadata_mut().insert(
            "nxf-reboot",
            tonic::metadata::MetadataValue::from_static(reboot),
        );
    }
    Ok(reply)
}

#[tonic::async_trait]
impl Machine for Agent {
    async fn status(&self, request: Request<StatusRequest>) -> Answer {
        let inputs = request.get_ref().include_inputs;
        let admin = authorize(&request, !inputs)?;
        worker(json!({"op":"status","includeInputs":inputs,"admin":admin})).await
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

    async fn fleet_upgrade(&self, request: Request<FleetUpgradeRequest>) -> Answer {
        authorize(&request, false)?;
        worker(json!({"op":"upgrade","fleet":true,"inputs":request.into_inner().inputs})).await
    }
    async fn hold(&self, request: Request<HoldRequest>) -> Answer {
        authorize(&request, false)?;
        let h = request.into_inner();
        worker(json!({"op":"hold","reason":h.reason,"until":h.until})).await
    }
    async fn doctor(&self, request: Request<Empty>) -> Answer {
        authorize(&request, false)?;
        worker(json!({"op":"doctor"})).await
    }
    async fn release(&self, request: Request<Empty>) -> Answer {
        authorize(&request, false)?;
        worker(json!({"op":"release"})).await
    }
    async fn auto_update(&self, request: Request<Empty>) -> Answer {
        authorize(&request, false)?;
        worker(json!({"op":"auto-update"})).await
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
    let channel = if request["op"] == "status" {
        channel.timeout(Duration::from_secs(30))
    } else if request["op"] == "fleet-upgrade" {
        channel.timeout(env::seconds(env::UPGRADE_TIMEOUT, 3 * 3600))
    } else {
        channel
    };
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
                Some("status") => {
                    client
                        .status(StatusRequest {
                            include_inputs: request["includeInputs"] == true,
                        })
                        .await
                }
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
                Some("fleet-upgrade") => {
                    client
                        .fleet_upgrade(FleetUpgradeRequest {
                            inputs: strings("inputs")?,
                        })
                        .await
                }
                Some("hold") => {
                    client
                        .hold(HoldRequest {
                            reason: request["reason"].as_str().ok_or("Missing reason")?.into(),
                            until: request["until"].as_u64(),
                        })
                        .await
                }
                Some("release") => client.release(Empty {}).await,
                Some("doctor") => client.doctor(Empty {}).await,
                Some("auto-update") => client.auto_update(Empty {}).await,
                Some("rollback") => client.rollback(RollbackRequest {}).await,
                _ => return Err("Unknown management operation".into()),
            }
            .map_err(|e| format!("{}: {}", e.code(), e.message()))?;
            let mut value: Value = serde_json::from_slice(&reply.get_ref().json)
                .map_err(|e| format!("Invalid management response: {e}"))?;
            if request["display"] == true {
                if let Some(reboot) = reply.metadata().get("nxf-reboot") {
                    value["rebootRequired"] = json!(reboot == "yes");
                }
            }
            Ok(value)
        })
}
