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
/// R7: a creator may assign a day before 1970 to imported work. The day must
/// still be a real calendar day. The SDK tests share these cases.
#[test]
fn pre_epoch_days_are_accepted_when_they_exist() {
    let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
        "../../../fixtures/contracts/pre-epoch-records.json"
    ))
    .unwrap();
    assert_eq!(cases.len(), 3);
    for case in cases {
        let raw = serde_json::to_vec(&case["record"]).unwrap();
        let result = hhh_core::contract::validate_record(&raw);
        if case["expected"] == "accepted" {
            assert_eq!(result.as_ref(), Ok(&case["record"]), "{}", case["name"]);
        } else {
            assert_eq!(result, Err("invalid"), "{}", case["name"]);
        }
    }
}
