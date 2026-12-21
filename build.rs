fn main() -> std::io::Result<()> {
    tonic_prost_build::compile_protos("proto/machine.proto")
}
