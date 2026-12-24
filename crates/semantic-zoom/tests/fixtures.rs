//! The fixture pairs in `tests/fixtures/pairs.json`, which any other
//! implementation of the alignment can be checked against.

use serde_json::Value;

#[test]
fn fixture_pairs_align_as_recorded() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/pairs.json"
    ))
    .unwrap();
    let cases: Vec<Value> = serde_json::from_str(&text).unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let got = semantic_zoom::align(
            case["short"].as_str().unwrap(),
            case["long"].as_str().unwrap(),
        );
        let anchors: Vec<(usize, usize)> = case["anchors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                (
                    p[0].as_u64().unwrap() as usize,
                    p[1].as_u64().unwrap() as usize,
                )
            })
            .collect();
        assert_eq!(got.anchors, anchors, "{name}: anchors");
        let coverage = case["coverage"].as_f64().unwrap();
        assert!(
            (got.coverage - coverage).abs() < 1e-9,
            "{name}: coverage {} vs {coverage}",
            got.coverage
        );
    }
}
