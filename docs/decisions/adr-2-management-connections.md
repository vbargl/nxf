# ADR-2 — Each PC chooses its management connections

**Accepted design.** Each PC may use direct, outbound, or combined management connections. Machines in one deployment may use different modes.

**First implementation: direct access only.** The CLI connects to the target PC's API over mTLS. The central endpoint, outbound connections to it, and combined mode are deferred to a future implementation. Whether a central endpoint should queue requests for offline PCs is deferred with it.

- **Outbound.** The PC initiates a connection to the configured endpoint. This supports central access when clients cannot reach the PC directly.
- **Direct.** A client connects to the PC’s API on the configured network. This supports operation without a central service.
- **Combined.** The same PC accepts direct clients while connected to a management endpoint. Both paths require authenticated, authorized access.

Connection direction is independent of [the machine’s flake](adr-1-machine-flakes.md). The source of desired configuration and the handling of concurrent changes remain separate design questions.

## Local client access

**Accepted.** All operator commands that manage an installed machine use its
gRPC API with mutual TLS, even on loopback. The server requires a client
certificate and enforces the same roles for every connection. Missing
credentials or an unavailable API stop the operation. The CLI has no direct
checkout or Unix socket fallback.

The service can run scheduled updates and recover a trial independently.
Its private systemd worker socket keeps transactions alive during an API
restart. SSH bootstraps machines before the service exists.
