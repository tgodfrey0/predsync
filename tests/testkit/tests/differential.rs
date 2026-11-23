use predsync_testkit::{
    TraceMode, generate_single_trace, generate_traces, manifest, reviewed_paths, run_trace_line,
    run_trace_line_no_alloc, run_vector, run_vector_no_alloc, sha256_hex, trace_mode,
};

#[test]
fn reviewed_seeds_are_checked_in_and_match_reference() {
    let paths = reviewed_paths();
    assert_eq!(paths.len(), 5, "the five reviewed seeds are the PR gate");
    for path in &paths {
        run_vector(path).unwrap_or_else(|error| panic!("alloc: {error}"));
        run_vector_no_alloc(path).unwrap_or_else(|error| panic!("no-alloc: {error}"));
        let line = std::fs::read_to_string(path).unwrap();
        run_trace_line_no_alloc(line.trim()).unwrap_or_else(|error| panic!("trace: {error}"));
    }
}

#[test]
fn generator_is_deterministic() {
    let single = generate_single_trace(7).unwrap();
    assert_eq!(single, generate_single_trace(7).unwrap());
    assert_eq!(single, generate_traces(7, 7).unwrap());
}

#[test]
fn generated_traces_match_reference() {
    let manifest = manifest().unwrap();
    let (start, end) = match trace_mode() {
        TraceMode::Quick => (manifest.seed_start, manifest.seed_start + 199),
        TraceMode::Full => (manifest.seed_start, manifest.seed_end),
    };

    let bytes = generate_traces(start, end).unwrap();
    if trace_mode() == TraceMode::Full {
        assert_eq!(
            sha256_hex(&bytes),
            manifest.hash,
            "trace manifest hash mismatch for seeds {start}..{end}"
        );
    }

    let mut checked = 0u64;
    for line in bytes
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let text = std::str::from_utf8(line).unwrap();
        run_trace_line(text).unwrap_or_else(|error| panic!("{error}"));
        checked += 1;
    }
    assert_eq!(checked, end - start + 1, "one trace line per seed");
}
