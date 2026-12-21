# ADR-2 — Each PC chooses its management connections

**Accepted design.** Each PC may use direct, outbound, or combined management connections. Machines in one deployment may use different modes.

**First implementation: direct access only.** The CLI connects to the target PC's API over mTLS. The central endpoint, outbound connections to it, and combined mode are deferred to a future implementation. Whether a central endpoint should queue requests for offline PCs is deferred with it.

- **Outbound.** The PC initiates a connection to the configured endpoint. This supports central access when clients cannot reach the PC directly.
- **Direct.** A client connects to the PC’s API on the configured network. This supports operation without a central service.
- **Combined.** The same PC accepts direct clients while connected to a management endpoint. Both paths require authenticated, authorized access.

Connection direction is independent of [the machine’s flake](adr-1-machine-flakes.md). The source of desired configuration and the handling of concurrent changes remain separate design questions.
