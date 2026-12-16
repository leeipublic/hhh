#[test]
fn compat_19_raw_record_gates_are_shared() {
    let cases: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("../../../fixtures/compat/records.json")).unwrap();
    for case in cases {
        let result = hhh_core::contract::validate_record(case["raw"].as_str().unwrap().as_bytes());
        assert_eq!(
            result.is_ok(),
            case["result"] == "accepted",
            "{}",
            case["name"]
        );
    }
}
