use predsync_testkit::{run_vector, scenario_paths};

#[test]
fn golden_vectors_match_reference() {
    let paths = scenario_paths();
    assert!(
        paths.len() >= 20,
        "expected all scenario vectors, found {}",
        paths.len()
    );
    for path in &paths {
        run_vector(path).unwrap_or_else(|error| panic!("{error}"));
    }
}
