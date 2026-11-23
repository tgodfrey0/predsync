fn main() {
    predsync_compiler::Builder::new()
        .set("schema/telemetry.yaml")
        .generate("telemetry.rs")
        .expect("generate telemetry wrapper");
}
