use predsync_testkit::{
    all_vector_paths, manifest, run_predictor_trace, run_vector, run_vector_no_alloc,
    scenario_paths,
};

#[test]
fn every_vector_file_matches_reference() {
    let paths = all_vector_paths();
    assert!(
        paths.len() >= 30,
        "expected all committed vectors, found {}",
        paths.len()
    );
    assert_eq!(scenario_paths().len(), 22, "expected every scenario vector");

    let mut scenarios = 0usize;
    let mut predictor_traces = 0usize;
    let mut manifests = 0usize;
    for path in &paths {
        let name = path.file_name().unwrap().to_string_lossy();
        if name == "traces.manifest.json" {
            manifest().unwrap_or_else(|error| panic!("{error}"));
            manifests += 1;
        } else if name.starts_with("predictor_") {
            run_predictor_trace(path).unwrap_or_else(|error| panic!("{error}"));
            predictor_traces += 1;
        } else {
            run_vector(path).unwrap_or_else(|error| panic!("alloc: {error}"));
            run_vector_no_alloc(path).unwrap_or_else(|error| panic!("no-alloc: {error}"));
            scenarios += 1;
        }
    }
    assert_eq!(scenarios, 22);
    assert_eq!(predictor_traces, 11);
    assert_eq!(manifests, 1);
}
