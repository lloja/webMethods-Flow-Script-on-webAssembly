//! Runs the project's own example flows through the interpreter.

use std::fs;
use std::path::{Path, PathBuf};

use fsl_wasm::interp::TRACE_LIMIT;
use fsl_wasm::{run_flow, run_flow_traced, FlowError, RunResult};
use serde_json::{json, Value};

fn examples_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../.bob/skills/wm-integration-skills/skills/flow/examples")
}

fn run_example(rel: &str, input: Value) -> Result<RunResult, FlowError> {
    let path = examples_dir().join("basic").join(rel);
    let src =
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    run_flow(&src, input)
}

/// Runs an example that must succeed and returns its output.
fn ok(rel: &str, input: Value) -> Value {
    run_example(rel, input)
        .unwrap_or_else(|e| panic!("{rel} failed: {e}"))
        .output
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

// ----- every example parses -----------------------------------------------------------------

fn collect_flows(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_flows(&path, out);
        } else if path.extension().is_some_and(|e| e == "flow") {
            out.push(path);
        }
    }
}

/// Examples that are not valid FSL according to the grammar; see docs/supported-subset.md.
/// - processOrderItems.flow: a `MAP {` that is never closed.
/// - sendEmailToRecipients.flow, httpGetAndParseJson.flow: `mimeHeader/Content-Type` and
///   `headers/X-API-Key` need backticks, because the grammar's `ID` token does not allow a hyphen.
const INVALID_EXAMPLES: &[&str] = &[
    "processOrderItems.flow",
    "sendEmailToRecipients.flow",
    "httpGetAndParseJson.flow",
];

#[test]
fn every_example_flow_parses_except_the_known_invalid_ones() {
    let mut files = Vec::new();
    collect_flows(&examples_dir(), &mut files);
    assert!(files.len() >= 15, "found only {} flows", files.len());
    for file in files {
        let name = file.file_name().unwrap().to_string_lossy().to_string();
        if INVALID_EXAMPLES.contains(&name.as_str()) {
            assert!(
                fsl_wasm::parser::parse(&fs::read_to_string(&file).unwrap()).is_err(),
                "{name} now parses; remove it from INVALID_EXAMPLES"
            );
            continue;
        }
        let src = fs::read_to_string(&file).unwrap();
        if let Err(e) = fsl_wasm::parser::parse(&src) {
            panic!("{} does not parse: {e}", file.display());
        }
    }
}

// ----- Math and strings ---------------------------------------------------------------------

#[test]
fn add_ints() {
    let out = ok(
        "Math/addInts/addInts.flow",
        json!({"num1": "2", "num2": "3"}),
    );
    assert_eq!(text(&out["result"]), "5");
}

#[test]
fn add_two_numbers_uses_64_bit_integers() {
    let out = ok(
        "Math/addTwoNumbers/addTwoNumbers.flow",
        json!({"num1": "4000000000", "num2": "3000000000"}),
    );
    assert_eq!(text(&out["sum"]), "7000000000");
    assert!(
        out.get("value").is_none(),
        "the `drop value` step should remove the leak"
    );
}

#[test]
fn add_two_numbers_rejects_decimals_and_text() {
    for (a, b) in [("3.14", "1"), ("abc", "1")] {
        let err = run_example(
            "Math/addTwoNumbers/addTwoNumbers.flow",
            json!({"num1": a, "num2": b}),
        )
        .unwrap_err();
        assert_eq!(err.name, "ServiceException");
    }
}

#[test]
fn string_concat() {
    let out = ok(
        "StringConcat/stringConcat.flow",
        json!({"str1": "foo", "str2": "bar"}),
    );
    assert_eq!(text(&out["result"]), "foobar");
}

#[test]
fn calculate_discount_formats_floats_like_java() {
    let out = ok(
        "FlowSteps/MAP/calculateDiscount.flow",
        json!({"originalPrice": "200", "discountPercent": "10"}),
    );
    assert_eq!(text(&out["discountAmount"]), "20.0");
    assert_eq!(text(&out["finalPrice"]), "180.0");
}

// ----- IF, BRANCH, SWITCH ------------------------------------------------------------------

#[test]
fn if_elseif_else() {
    let cases = [
        (1500, "APPROVED", "High value order approved"),
        (500, "APPROVED", "Standard order approved"),
        (50, "PENDING", "Low value order requires review"),
        (-5, "REJECTED", "Invalid order amount"),
    ];
    for (amount, status, message) in cases {
        let out = ok(
            "FlowSteps/IF-ELSEIF-ELSE/validateOrderAmount.flow",
            json!({"orderAmount": amount}),
        );
        assert_eq!(text(&out["validationStatus"]), status, "amount {amount}");
        assert_eq!(text(&out["message"]), message, "amount {amount}");
    }
}

#[test]
fn switch_cases_and_default() {
    let file = "FlowSteps/SWITCH/routeByOrderStatus.flow";
    assert_eq!(
        text(&ok(file, json!({"orderStatus": "NEW"}))["action"]),
        "CREATE"
    );
    assert_eq!(
        text(&ok(file, json!({"orderStatus": "SHIPPED"}))["action"]),
        "NOTIFY"
    );
    assert_eq!(
        text(&ok(file, json!({"orderStatus": "LOST"}))["action"]),
        "REVIEW"
    );
}

#[test]
fn branch_labels_null_and_default() {
    let file = "FlowSteps/BRANCH/routeByCustomerType.flow";
    assert_eq!(
        text(&ok(file, json!({"customerType": "VIP"}))["discountLevel"]),
        "PREMIUM"
    );
    assert_eq!(text(&ok(file, json!({}))["discountLevel"]), "NONE");
    assert_eq!(
        text(&ok(file, json!({"customerType": "WHO"}))["discountLevel"]),
        "BASIC"
    );
}

// ----- loops --------------------------------------------------------------------------------

#[test]
fn do_until() {
    let out = ok(
        "FlowSteps/DO-UNTIL/incrementUntilTarget.flow",
        json!({"targetValue": "5"}),
    );
    assert_eq!(text(&out["counter"]), "5");
    assert_eq!(text(&out["message"]), "Target value reached");
}

#[test]
fn while_loop() {
    let out = ok("FlowSteps/WHILE/whileLoopDouble.flow", json!({"X": "3"}));
    assert_eq!(text(&out["Y"]), "6");
}
#[test]
fn negative_max_iteration_means_no_limit() {
    // The Designer writes `maxIteration: -1` on WHILE and DO.
    let src = r#"
        service count (input { String go; } output { String n; }) {
            MAP { set n = "0"; }
            WHILE (n != "3") {
                maxIteration: -1
                INVOKE pub.math:addInts {
                    input {
                        mapSource { String n; }
                        mapTarget { String num1; String num2; }
                        copy n -> num1;
                        set num2 = "1";
                    }
                    output {
                        mapSource { String value; }
                        mapTarget { String n; }
                        copy `value` -> n;
                    }
                }
            }
        }
    "#;
    let out = run_flow(src, json!({"go": "1"})).unwrap().output;
    assert_eq!(text(&out["n"]), "3");
    let capped = src.replace("maxIteration: -1", "maxIteration: 2");
    let out = run_flow(&capped, json!({"go": "1"})).unwrap().output;
    assert_eq!(text(&out["n"]), "2");
}

#[test]
fn break_leaves_the_loop() {
    let out = ok(
        "FlowSteps/BREAK/breakOnThreshold.flow",
        json!({"threshold": "5"}),
    );
    assert_eq!(text(&out["counter"]), "5");
}

#[test]
fn continue_skips_the_rest_of_the_iteration() {
    let out = ok(
        "FlowSteps/CONTINUE/continueSkipZeroPrices.flow",
        json!({"maxCount": "5"}),
    );
    assert_eq!(text(&out["processedCount"]), "4");
    assert_eq!(text(&out["currentCount"]), "5");
}

// ----- TRY, EXIT ----------------------------------------------------------------------------

#[test]
fn try_finally_runs_the_finally_block() {
    let r = run_example(
        "FlowSteps/TRY_FINALLY/tryFinallyExample.flow",
        json!({"num1": "1", "num2": "2"}),
    )
    .unwrap();
    assert_eq!(text(&r.output["result"]), "3");
    assert_eq!(text(&r.output["status"]), "COMPLETED");
    assert!(r
        .logs
        .contains(&"Try-Finally execution completed".to_string()));
}

#[test]
fn try_catch_success_path() {
    let r = run_example(
        "FlowSteps/TRY-CATCH/tryCatchExample.flow",
        json!({"dividend": "10", "divisor": "2"}),
    )
    .unwrap();
    assert_eq!(text(&r.output["result"]), "5");
    assert_eq!(text(&r.output["status"]), "SUCCESS");
    assert_eq!(r.logs, vec!["Division operation completed".to_string()]);
}

#[test]
fn try_catch_failure_path() {
    let r = run_example(
        "FlowSteps/TRY-CATCH/tryCatchExample.flow",
        json!({"dividend": "10", "divisor": "0"}),
    )
    .unwrap();
    assert_eq!(text(&r.output["status"]), "ERROR");
    assert_eq!(text(&r.output["errorMessage"]), "/ by zero");
    assert_eq!(r.logs.len(), 2, "catch and finally both log");
}

#[test]
fn exit_with_failure_raises_an_error() {
    let file = "FlowSteps/EXIT/handleCriticalError.flow";
    let err = run_example(
        file,
        json!({"severity": "CRITICAL", "errorMessage": "disk"}),
    )
    .unwrap_err();
    assert!(err.message.contains("Critical error"), "{err}");
    assert_eq!(
        text(&ok(file, json!({"severity": "HIGH"}))["status"]),
        "WARNING"
    );
    assert_eq!(
        text(&ok(file, json!({"severity": "LOW"}))["status"]),
        "INFO"
    );
}

// ----- inline flows -------------------------------------------------------------------------

#[test]
fn loop_sums_items() {
    // A corrected copy of examples/basic/FlowSteps/LOOP/processOrderItems.flow, which does not parse.
    let src = r#"
        service sumItems (
            input { recordList items { String price; String qty; } }
            output { String total; String count; }
        ) {
            MAP { set total = "0.0"; set count = "0"; }
            LOOP {
                inputArray: "/items"
                INVOKE pub.math:multiplyFloats {
                    input { copy items/price -> num1; copy items/qty -> num2; }
                    output { copy value -> lineTotal; }
                }
                INVOKE pub.math:addFloats {
                    input { copy total -> num1; copy lineTotal -> num2; }
                    output { copy value -> total; }
                }
                INVOKE pub.math:addInts {
                    input { copy count -> num1; set num2 = "1"; }
                    output { copy value -> count; }
                }
            }
        }
    "#;
    let input = json!({"items": [{"price": "2.5", "qty": "2"}, {"price": "2", "qty": "1"}]});
    let out = run_flow(src, input).unwrap().output;
    assert_eq!(text(&out["total"]), "7.0");
    assert_eq!(text(&out["count"]), "2");
}

#[test]
fn loop_collects_an_output_array_and_restores_the_input() {
    let src = r#"
        service shout (input { String names[]; } output { String upper[]; String names[]; }) {
            LOOP {
                inputArray: "/names"
                outputArray: "/upper"
                INVOKE pub.string:toUpper {
                    input { copy names -> inString; }
                    output { copy value -> upper; }
                }
            }
        }
    "#;
    let out = run_flow(src, json!({"names": ["a", "b"]})).unwrap().output;
    assert_eq!(out["upper"], json!(["A", "B"]));
    assert_eq!(out["names"], json!(["a", "b"]));
}

#[test]
fn repeat_on_failure_retries() {
    let src = r#"
        service retry (output { String tries; }) {
            MAP { set tries = "0"; }
            REPEAT {
                count: 3
                repeatOn: FAILURE
                INVOKE pub.math:addInts {
                    input { copy tries -> num1; set num2 = "1"; }
                    output { copy value -> tries; }
                }
                INVOKE pub.math:divideInts {
                    input { set num1 = "1"; set num2 = "0"; }
                }
            }
        }
    "#;
    let err = run_flow(src, json!({})).unwrap_err();
    assert_eq!(err.message, "/ by zero");
    let src_ok = src.replace("set num2 = \"0\"", "set num2 = \"1\"");
    let out = run_flow(&src_ok, json!({})).unwrap().output;
    assert_eq!(text(&out["tries"]), "1", "no retry when the body succeeds");
}

#[test]
fn sequence_exit_on_success_swallows_failures() {
    let src = r#"
        service pick (output { String winner; }) {
            SEQUENCE {
                exitOn: SUCCESS
                INVOKE pub.math:divideInts { input { set num1 = "1"; set num2 = "0"; } }
                MAP { set winner = "second"; }
                MAP { set winner = "third"; }
            }
        }
    "#;
    let out = run_flow(src, json!({})).unwrap().output;
    assert_eq!(text(&out["winner"]), "second");
}

#[test]
fn branch_with_evaluated_labels() {
    let src = r#"
        service grade (input { String score; } output { String grade; }) {
            BRANCH {
                evaluateLabels: true
                SEQUENCE { label: "score >= 90" MAP { set grade = "A"; } }
                SEQUENCE { label: "score >= 50" MAP { set grade = "B"; } }
                SEQUENCE { label: "$default" MAP { set grade = "C"; } }
            }
        }
    "#;
    let grade = |s: &str| text(&run_flow(src, json!({"score": s})).unwrap().output["grade"]);
    assert_eq!(grade("95"), "A");
    assert_eq!(grade("60"), "B");
    assert_eq!(grade("10"), "C");
}

#[test]
fn iteration_count_is_zero_based_and_works_in_substitution() {
    let src = r#"
        service rows (input { String rows[]; } output { String seen; }) {
            MAP { set seen = ""; }
            LOOP {
                inputArray: "/rows"
                IF (%$iterationCount% != "0") {
                    MAP { set (variable) seen = "%seen%%rows%;"; }
                }
            }
        }
    "#;
    let out = run_flow(src, json!({"rows": ["header", "a", "b"]}))
        .unwrap()
        .output;
    assert_eq!(text(&out["seen"]), "a;b;");
}

#[test]
fn indexed_substitution_reads_the_iteration_variable() {
    let src = r#"
        service pick (input { String rows[]; String slots[]; } output { String seen; }) {
            MAP { set seen = ""; }
            LOOP {
                inputArray: "/slots"
                MAP { set (variable) seen = "%seen%%rows[$iterationCount]%"; }
            }
        }
    "#;
    let out = run_flow(
        src,
        json!({"rows": ["x", "y", "z"], "slots": ["_", "_", "_"]}),
    )
    .unwrap()
    .output;
    assert_eq!(text(&out["seen"]), "xyz");
    let whole = run_flow(
        "service s { LOOP { inputArray: \"/a\" MAP; } }",
        json!({"a": [1]}),
    )
    .unwrap()
    .output;
    assert!(
        whole.get("$iterationCount").is_none(),
        "the system variable must not leak"
    );
}

#[test]
fn exit_from_iteration_skips_one_loop_pass() {
    let src = r#"
        service skip (input { String rows[]; } output { String n; }) {
            MAP { set n = "0"; }
            LOOP {
                inputArray: "/rows"
                IF (rows == "drop") {
                    EXIT { signal: "SUCCESS" exitFrom: "$iteration" }
                }
                INVOKE pub.math:addInts {
                    input { copy n -> num1; set num2 = "1"; }
                    output { copy value -> n; }
                }
            }
        }
    "#;
    let out = run_flow(src, json!({"rows": ["a", "drop", "b"]}))
        .unwrap()
        .output;
    assert_eq!(text(&out["n"]), "2");
}

#[test]
fn retries_counts_from_zero() {
    let src = r#"
        service r (output { String trail; }) {
            MAP { set trail = ""; }
            REPEAT {
                count: 3
                repeatOn: SUCCESS
                MAP { set (variable) trail = "%trail%%$retries%"; }
            }
        }
    "#;
    let out = run_flow(src, json!({})).unwrap().output;
    assert_eq!(text(&out["trail"]), "012");
}
#[test]
fn set_variable_substitutes_tokens() {
    let src = r#"
        service greet (input { String name; } output { String hello; }) {
            MAP { set (variable) hello = "Hello, %name%!"; }
        }
    "#;
    let out = run_flow(src, json!({"name": "Ada"})).unwrap().output;
    assert_eq!(text(&out["hello"]), "Hello, Ada!");
}

#[test]
fn backtick_paths_and_the_long_arrow_copy_nested_fields() {
    let src = r#"
        service paths (input { record body { String id; }; } output { String got; String idx; }) {
            MAP {
                copy `/body/id` --> `/got`;
                copy `body`/`id` -> idx;
            }
        }
    "#;
    let out = run_flow(src, json!({"body": {"id": "7"}})).unwrap().output;
    assert_eq!(text(&out["got"]), "7");
    assert_eq!(text(&out["idx"]), "7");
}
#[test]
fn backtick_paths_accept_array_indexes() {
    // The Designer exports `/locks[0]/target`; it used to be read as one field named `locks[0]`.
    let src = r#"
        service idx (
            input { record rows[] { String n; }; String slots[]; }
            output { String first; String second; String seen; record out[] { String n; }; }
        ) {
            MAP {
                copy `/rows[0]/n` --> `/first`;
                copy `/rows[1]/n` --> `/second`;
                copy `/rows[1]/n` --> `/out[2]/n`;
                set seen = "";
            }
            LOOP {
                inputArray: "/slots"
                MAP { copy `/rows[$iterationCount]/n` --> `/last`; set (variable) seen = "%seen%%last%"; }
            }
            MAP { drop `/rows[0]`; drop `/last`; }
        }
    "#;
    let out = run_flow(
        src,
        json!({"rows": [{"n": "a"}, {"n": "b"}], "slots": ["_", "_"]}),
    )
    .unwrap()
    .output;
    assert_eq!(text(&out["first"]), "a");
    assert_eq!(text(&out["second"]), "b");
    assert_eq!(text(&out["seen"]), "ab");
    assert_eq!(out["out"][2]["n"], json!("b"));
}

// ----- MAPFOREACH ----------------------------------------------------------------------------

#[test]
fn mapforeach_maps_each_element_and_filters_with_condition() {
    let src = r#"
        service contacts (input { recordList people { } } output { recordList contacts { } }) {
            MAP {
                MAPFOREACH {
                    inArray: "/people";
                    outArray: "/contacts";
                    condition: active == "yes";
                    MAP {
                        copy first -> name;
                        set kind = "person";
                    }
                };
            }
        }
    "#;
    let input = json!({"people": [
        {"first": "Ann", "active": "yes"},
        {"first": "Bob", "active": "no"},
        {"first": "Cy", "active": "yes"}
    ]});
    let out = run_flow(src, input).unwrap().output;
    assert_eq!(
        out["contacts"],
        json!([{"name": "Ann", "kind": "person"}, {"name": "Cy", "kind": "person"}])
    );
}

#[test]
fn mapforeach_without_out_array_overwrites_the_input_array() {
    let src = r#"
        service shape (input { recordList rows { } } output { recordList rows { } }) {
            MAP { MAPFOREACH { inArray: "/rows"; MAP { copy a -> b; } }; }
        }
    "#;
    let out = run_flow(src, json!({"rows": [{"a": "1", "z": "x"}, {"a": "2"}]}))
        .unwrap()
        .output;
    assert_eq!(out["rows"], json!([{"b": "1"}, {"b": "2"}]));
}

#[test]
fn mapforeach_copy_modes() {
    let flow = |mode: &str| {
        format!(
            r#"service m (input {{ }} output {{ }}) {{
                MAP {{ MAPFOREACH {{ copyMode: {mode}; inArray: "/src"; outArray: "/dst"; MAP {{ copy v -> n; }} }}; }}
            }}"#
        )
    };
    let input = json!({"src": [{"v": "a"}, {"v": "b"}], "dst": [{"n": "old", "keep": "me"}]});
    let out = run_flow(&flow("OVERWRITE"), input.clone()).unwrap().output;
    assert_eq!(out["dst"], json!([{"n": "a"}, {"n": "b"}]));
    let out = run_flow(&flow("APPEND"), input.clone()).unwrap().output;
    assert_eq!(
        out["dst"],
        json!([{"n": "old", "keep": "me"}, {"n": "a"}, {"n": "b"}])
    );
    let out = run_flow(&flow("MERGE"), input).unwrap().output;
    assert_eq!(out["dst"], json!([{"n": "a", "keep": "me"}, {"n": "b"}]));
}

#[test]
fn mapforeach_nests() {
    let src = r#"
        service nest (input { } output { }) {
            MAP {
                MAPFOREACH {
                    inArray: "/orders";
                    outArray: "/summary";
                    MAP {
                        copy id -> id;
                        MAPFOREACH { inArray: "lines"; outArray: "skus"; MAP { copy sku -> code; } };
                    }
                };
            }
        }
    "#;
    let input =
        json!({"orders": [{"id": "1", "lines": [{"sku": "x"}, {"sku": "y"}]}, {"id": "2"}]});
    let out = run_flow(src, input).unwrap().output;
    assert_eq!(
        out["summary"],
        json!([{"id": "1", "skus": [{"code": "x"}, {"code": "y"}]}, {"id": "2", "skus": []}])
    );
}

#[test]
fn mapforeach_restores_the_pipeline_after_an_error() {
    let src = r#"
        service bad (input { } output { String seen; }) {
            TRY {
                MAP { MAPFOREACH { inArray: "/rows"; MAP { INVOKE pub.string:length; } }; }
            } CATCH {
                MAP { copy marker -> seen; }
            }
        }
    "#;
    let out = run_flow(src, json!({"rows": [{"a": "1"}], "marker": "outer"}))
        .unwrap()
        .output;
    assert_eq!(text(&out["seen"]), "outer");
}

#[test]
fn mapforeach_rejects_a_non_array() {
    let src = r#"service s { MAP { MAPFOREACH { inArray: "/x"; MAP { copy a -> b; } }; } }"#;
    let err = run_flow(src, json!({"x": "text"})).unwrap_err();
    assert!(err.message.contains("not an array"), "{err}");
}

// ----- services added after the first release ------------------------------------------------

#[test]
fn rounding_and_formatting_through_a_flow() {
    let src = r##"
        service price (input { String amount; } output { String shown; }) {
            INVOKE pub.math:roundNumber {
                input { copy amount -> num; set numberOfDigits = "2"; }
                output { copy roundedNumber -> rounded; }
            }
            INVOKE pub.string:numericFormat {
                input { copy rounded -> num; set pattern = "#,##0.00"; }
                output { copy value -> shown; }
            }
        }
    "##;
    let out = run_flow(src, json!({"amount": "1234.565"})).unwrap().output;
    assert_eq!(text(&out["shown"]), "1,234.57");
}

#[test]
fn hashtable_and_document_services_in_a_flow() {
    let src = r#"
        service table (input { } output { String color; String count; recordList sorted { } }) {
            INVOKE pub.hashtable:createHashtable { output { copy hashtable -> table; } }
            INVOKE pub.hashtable:put {
                input { copy table -> hashtable; set key = "color"; set value = "red"; }
                output { copy hashtable -> table; }
            }
            INVOKE pub.hashtable:get {
                input { copy table -> hashtable; set key = "color"; }
                output { copy value -> color; }
            }
            INVOKE pub.hashtable:size {
                input { copy table -> hashtable; }
                output { copy size -> count; }
            }
        }
    "#;
    let out = run_flow(src, json!({})).unwrap().output;
    assert_eq!(text(&out["color"]), "red");
    assert_eq!(text(&out["count"]), "1");
}

#[test]
fn is_date_and_lookups_in_a_flow() {
    let src = r#"
        service lookups (input { String day; recordList rows { } } output { String valid; String color; String country; }) {
            INVOKE pub.string:isDate {
                input { copy day -> inString; set pattern = "yyyy-MM-dd"; }
                output { copy isDate -> valid; }
            }
            INVOKE pub.hashtable:createHashtable { output { copy hashtable -> table; } }
            INVOKE pub.hashtable:put {
                input { copy table -> hashtable; set key = "color"; set value = "red"; }
                output { copy hashtable -> table; }
            }
            INVOKE pub.string:lookupDictionary {
                input { copy table -> hashtable; set key = "color"; }
                output { copy value -> color; }
            }
            INVOKE pub.string:lookupTable {
                input { copy rows -> lookupTable; set key = "de"; set ignoreCase = "true"; }
                output { copy value -> country; }
            }
        }
    "#;
    let rows = json!([["US", "United States"], ["DE", "Germany"]]);
    let out = run_flow(src, json!({"day": "2024-03-05", "rows": rows}))
        .unwrap()
        .output;
    assert_eq!(text(&out["valid"]), "true");
    assert_eq!(text(&out["color"]), "red");
    assert_eq!(text(&out["country"]), "Germany");
    let out = run_flow(src, json!({"day": "not a date", "rows": rows}))
        .unwrap()
        .output;
    assert_eq!(text(&out["valid"]), "false");
}

#[test]
fn date_services_in_a_flow() {
    let src = r#"
        service when (input { } output { String formatted; }) {
            INVOKE pub.date:dateBuild {
                input { set pattern = "yyyy-MM-dd"; set year = "2024"; set month = "2"; set dayofmonth = "28"; }
                output { copy value -> built; }
            }
            INVOKE pub.date:incrementDate {
                input { copy built -> startDate; set startDatePattern = "yyyy-MM-dd"; set addDays = "2"; }
                output { copy endDate -> formatted; }
            }
        }
    "#;
    let out = run_flow(src, json!({})).unwrap().output;
    assert_eq!(text(&out["formatted"]), "2024-03-01");
}

#[test]
fn json_array_iterator_in_a_loop() {
    let src = r#"
        service readBatches (
            input { String json; }
            output { String batches; String elements; }
        ) {
            INVOKE pub.json:getArrayIterator {
                input { copy json -> jsonStream; set arrayPaths = ["/a"]; }
                output { copy iterator -> iterator; }
            }
            MAP { set hasMore = "true"; set batches = "0"; set elements = "0"; }
            WHILE (hasMore == "true") {
                INVOKE pub.json:getNextBatch {
                    input { copy iterator -> iterator; set batchSize = "2"; }
                    output { copy iterationStatus/hasNext -> hasMore; copy iterationStatus/numberOfElementsInBatch -> inBatch; }
                }
                INVOKE pub.math:addInts {
                    input { copy batches -> num1; set num2 = "1"; }
                    output { copy value -> batches; }
                }
                INVOKE pub.math:addInts {
                    input { copy elements -> num1; copy inBatch -> num2; }
                    output { copy value -> elements; }
                }
            }
            INVOKE pub.json:closeArrayIterator {
                input { copy iterator -> iterator; }
            }
        }
    "#;
    let r = run_flow(src, json!({"json": "{\"a\":[1,2,3,4,5]}"})).unwrap();
    assert_eq!(text(&r.output["batches"]), "3");
    assert_eq!(text(&r.output["elements"]), "5");
}

#[test]
fn schema_validation_in_a_flow() {
    let src = r#"
        interface Sandbox
        service testSchemaValidation (
            input {
                String jsonString { required: false; };
                String schemaPath { required: false; };
                String case;
            }
        ) {
            BRANCH {
                switch: "/case"
                SEQUENCE {
                    label: "1"
                    INVOKE pub.json.schema:validate {
                        validateInput: false
                        validateOutput: false
                    }
                }
                SEQUENCE {
                    label: "2"
                    INVOKE pub.json:jsonStringToDocument {
                        validateInput: false
                        validateOutput: false
                        input {
                            mapSource { String jsonString; }
                            mapTarget { String jsonString; }
                            copy `/jsonString` --> `/jsonString`;
                        }
                        output {
                            drop `/jsonString`;
                        }
                    }
                    INVOKE pub.json.schema:validate {
                        validateInput: false
                        validateOutput: false
                        input {
                            mapSource { record document { allowUnspecifiedFields: true; }; }
                            mapTarget { record jsonDocument { required: false; allowUnspecifiedFields: true; }; }
                            copy `/document` --> `/jsonDocument`;
                        }
                    }
                }
            }
        }
    "#;

    let schema =
        r#"{"type": "object", "required": ["id"], "properties": {"id": {"type": "integer"}}}"#;

    // Case 1: valid jsonString
    let r1 = run_flow(
        src,
        json!({
            "case": "1",
            "jsonString": "{\"id\": 42}",
            "schemaPath": schema
        }),
    )
    .unwrap();
    assert_eq!(r1.output["isValid"], "true");
    assert_eq!(r1.output["errors"], json!([]));

    // Case 1: invalid jsonString
    let r1_bad = run_flow(
        src,
        json!({
            "case": "1",
            "jsonString": "{\"id\": \"not_an_int\"}",
            "schemaPath": schema
        }),
    )
    .unwrap();
    assert_eq!(r1_bad.output["isValid"], "false");
    assert_eq!(r1_bad.output["errors"].as_array().unwrap().len(), 1);

    // Case 2: valid jsonDocument parsed from jsonString
    let r2 = run_flow(
        src,
        json!({
            "case": "2",
            "jsonString": "{\"id\": 100}",
            "schemaPath": schema
        }),
    )
    .unwrap();
    assert_eq!(r2.output["isValid"], "true");
    assert_eq!(r2.output["errors"], json!([]));
}

#[test]
fn storage_services_in_a_flow() {
    let src = r#"
        service testStorage (output { Document retrieved; StringList allKeys; String deletedCount; }) {
            INVOKE pub.storage:registerStore {
                input { set storeName = "test_store"; }
            }
            INVOKE pub.storage:put {
                input {
                    set storeName = "test_store";
                    set key = "doc1";
                    set value = { name: "Order-A", total: 250 };
                }
            }
            INVOKE pub.storage:put {
                input {
                    set storeName = "test_store";
                    set key = "doc2";
                    set value = { name: "Order-B", total: 400 };
                }
            }
            INVOKE pub.storage:get {
                input { set storeName = "test_store"; set key = "doc1"; }
                output { copy value -> retrieved; }
            }
            INVOKE pub.storage:keys {
                input { set storeName = "test_store"; }
                output { copy keys -> allKeys; }
            }
            INVOKE pub.storage:deleteStore {
                input { set storeName = "test_store"; }
                output { copy count -> deletedCount; }
            }
        }
    "#;

    let r = run_flow(src, json!({})).unwrap();
    assert_eq!(r.output["retrieved"]["name"], "Order-A");
    assert_eq!(r.output["retrieved"]["total"], 250);
    assert_eq!(r.output["allKeys"], json!(["doc1", "doc2"]));
    assert_eq!(r.output["deletedCount"], "2");
}

#[test]
fn cache_contents_outlive_a_run_and_names_must_be_declared() {
    fsl_wasm::cache::configure(&json!({"TestMgr": ["TestCache"]})).unwrap();
    let put = r#"
        service cachePut {
            INVOKE pub.cache:put {
                input {
                    set cacheManagerName = "TestMgr";
                    set cacheName = "TestCache";
                    set key = "order-1";
                    set value = { total: 250 };
                }
            }
        }
    "#;
    let get = r#"
        service cacheGet (output { Document cached; String there; }) {
            INVOKE pub.cache:get {
                input { set cacheManagerName = "TestMgr"; set cacheName = "TestCache"; set key = "order-1"; }
                output { copy value -> cached; }
            }
            INVOKE pub.cache:containsKey {
                input { set cacheManagerName = "TestMgr"; set cacheName = "TestCache"; set key = "order-1"; }
                output { copy found -> there; }
            }
        }
    "#;
    run_flow(put, json!({})).unwrap();
    let r = run_flow(get, json!({})).unwrap();
    assert_eq!(r.output["cached"]["total"], 250);
    assert_eq!(r.output["there"], "true");

    fsl_wasm::cache::reset();
    let r = run_flow(get, json!({})).unwrap();
    assert_eq!(r.output["there"], "false");

    // a cache that was not declared is a ServiceException
    let undeclared = put.replace("TestCache", "Elsewhere");
    let err = run_flow(&undeclared, json!({})).unwrap_err();
    assert!(err.message.contains("Elsewhere"), "{err}");
}

#[test]
fn compress_and_decompress_in_a_flow() {
    let src = r#"
        service compressRoundTrip (
            output { String matches; String matchesDeflate; }
        ) {
            INVOKE pub.string:stringToBytes {
                input { set string = "hello world hello world"; set encoding = "UTF-8"; }
                output { copy bytes -> rawBytes; }
            }
            INVOKE pub.compress:compressData {
                input {
                    set compressionScheme = "gzip";
                    set loadAs = "bytes";
                    mapTarget { Document data { } }
                    copy rawBytes -> data/bytes;
                }
                output {
                    mapSource { Document compressedData { } }
                    copy compressedData/bytes -> gzBytes;
                }
            }
            INVOKE pub.compress:decompressData {
                input {
                    set compressionScheme = "gzip";
                    set loadAs = "bytes";
                    mapTarget { Document data { } }
                    copy gzBytes -> data/bytes;
                }
                output {
                    mapSource { Document decompressedData { } }
                    copy decompressedData/bytes -> backBytes;
                }
            }
            INVOKE pub.string:bytesToString {
                input { copy backBytes -> bytes; set encoding = "UTF-8"; }
                output { copy string -> backString; }
            }
            INVOKE pub.string:compareStrings {
                input { set inString1 = "hello world hello world"; copy backString -> inString2; }
                output { copy isEqual -> matches; }
            }
            INVOKE pub.compress:compressData {
                input {
                    set compressionScheme = "deflate";
                    set loadAs = "bytes";
                    mapTarget { Document data { } }
                    copy rawBytes -> data/bytes;
                }
                output {
                    mapSource { Document compressedData { } }
                    copy compressedData/bytes -> deflateBytes;
                }
            }
            INVOKE pub.compress:decompressData {
                input {
                    set compressionScheme = "deflate";
                    set loadAs = "bytes";
                    mapTarget { Document data { } }
                    copy deflateBytes -> data/bytes;
                }
                output {
                    mapSource { Document decompressedData { } }
                    copy decompressedData/bytes -> backBytes2;
                }
            }
            INVOKE pub.string:bytesToString {
                input { copy backBytes2 -> bytes; set encoding = "UTF-8"; }
                output { copy string -> backString2; }
            }
            INVOKE pub.string:compareStrings {
                input { set inString1 = "hello world hello world"; copy backString2 -> inString2; }
                output { copy isEqual -> matchesDeflate; }
            }
        }
    "#;
    let out = run_flow(src, json!({})).unwrap().output;
    assert_eq!(text(&out["matches"]), "true", "gzip round trip failed");
    assert_eq!(
        text(&out["matchesDeflate"]),
        "true",
        "deflate round trip failed"
    );
}

// ----- limits and errors ---------------------------------------------------------------------

#[test]
fn infinite_loop_hits_the_step_limit() {
    let err = run_flow("service spin { WHILE (true) { MAP; } }", json!({})).unwrap_err();
    assert_eq!(err.name, "StepLimitExceeded");
}

#[test]
fn step_limit_cannot_be_caught() {
    let src = "service spin { TRY { WHILE (true) { MAP; } } CATCH { MAP; } }";
    let err = run_flow(src, json!({})).unwrap_err();
    assert_eq!(err.name, "StepLimitExceeded");
}

#[test]
fn unsupported_service_is_an_error() {
    let err = run_flow("service s { INVOKE pub.client:soapHTTP { } }", json!({})).unwrap_err();
    assert!(err.message.contains("not supported"), "{err}");
}

#[test]
fn http_client_runs_through_the_host_hook() {
    fsl_wasm::host::set_http_hook(Some(Box::new(|req| {
        let req: serde_json::Value = serde_json::from_str(req).unwrap();
        assert_eq!(req["method"], "GET");
        assert_eq!(req["url"], "http://example.test/x");
        Ok(json!({
            "status": 200,
            "statusMessage": "OK",
            "headers": [["Content-Type", "text/plain"]],
            "body": "aGk=",
        })
        .to_string())
    })));
    let src = r#"service s (input { String u; } output { String text; String code; }) {
        INVOKE pub.client:http {
            input { set method = "get"; copy u -> url; }
        }
        INVOKE pub.string:bytesToString {
            input { copy body/bytes -> bytes; }
            output { copy string -> text; }
        }
        MAP { copy header/status -> code; }
    }"#;
    let r = run_flow(src, json!({"u": "http://example.test/x"}));
    fsl_wasm::host::set_http_hook(None);
    let out = r.unwrap().output;
    assert_eq!(out["text"], "hi");
    assert_eq!(out["code"], "200");
}

#[test]
fn unbalanced_braces_are_a_parse_error() {
    let err = run_flow("service s { MAP { set a = \"1\"; }", json!({})).unwrap_err();
    assert_eq!(err.name, "ParseError");
}

#[test]
fn input_must_be_an_object() {
    assert!(run_flow("service s { MAP; }", json!([1, 2])).is_err());
}

#[test]
fn angle_brackets_mean_not_equals() {
    let src = r#"
        service neq (input { String a; } output { String r; }) {
            IF (a <> "x") { MAP { set r = "different"; } }
            ELSE { MAP { set r = "same"; } }
        }
    "#;
    let out = run_flow(src, json!({"a": "y"})).unwrap().output;
    assert_eq!(text(&out["r"]), "different");
    let out = run_flow(src, json!({"a": "x"})).unwrap().output;
    assert_eq!(text(&out["r"]), "same");
}

#[test]
fn break_and_continue_are_rejected_inside_a_loop() {
    for kw in ["BREAK", "CONTINUE"] {
        let src = format!(r#"service s {{ LOOP {{ inputArray: "/items"; {kw} }} }}"#);
        let err = run_flow(&src, json!({"items": ["a"]})).unwrap_err();
        assert_eq!(err.name, "ParseError", "{kw}");
        assert!(err.message.contains("DO or WHILE"), "{err}");
    }
}

#[test]
fn trace_records_the_pipeline_after_each_step() {
    let src = r#"
        service s (output { String r; }) {
            MAP { set a = "1"; }
            IF (a == "1") { MAP { set r = "yes"; } }
            ELSE { MAP { set r = "no"; } }
        }
    "#;
    assert!(
        run_flow(src, json!({})).unwrap().trace.is_empty(),
        "off by default"
    );

    let r = run_flow_traced(src, json!({}), true).unwrap();
    let steps: Vec<(&str, usize)> = r.trace.iter().map(|t| (t.step.as_str(), t.depth)).collect();
    // A block is recorded after the steps inside it.
    assert_eq!(steps, [("MAP", 1), ("MAP", 2), ("IF", 1)]);
    assert_eq!(r.trace[0].pipeline, json!({"a": "1"}));
    assert_eq!(r.trace[2].pipeline, json!({"a": "1", "r": "yes"}));
    assert!(r.trace.iter().all(|t| t.error.is_none()));
    assert!(!r.trace_truncated);
    assert_eq!(r.output, json!({"r": "yes"}));
}

#[test]
fn trace_names_invoke_steps_and_records_caught_failures() {
    let src = r#"
        service s (output { String caught; }) {
            TRY {
                INVOKE pub.math:divideInts { input { set num1 = "1"; set num2 = "0"; } }
            }
            CATCH { MAP { set caught = "yes"; } }
        }
    "#;
    let r = run_flow_traced(src, json!({}), true).unwrap();
    let invoke = r
        .trace
        .iter()
        .find(|t| t.step == "INVOKE pub.math:divideInts")
        .expect("the invoke is traced");
    assert!(invoke.error.as_deref().unwrap().contains("/ by zero"));
    assert_eq!(invoke.depth, 2);
    let try_step = r.trace.iter().find(|t| t.step == "TRY").unwrap();
    assert!(try_step.error.is_none(), "the TRY itself succeeded");
    assert_eq!(try_step.pipeline["caught"], "yes");
}

#[test]
fn trace_stops_recording_at_the_limit() {
    let src = r#"service s { LOOP { inputArray: "/items"; MAP { set x = "1"; } } }"#;
    let items: Vec<Value> = (0..TRACE_LIMIT + 5).map(|i| json!(i.to_string())).collect();
    let r = run_flow_traced(src, json!({ "items": items }), true).unwrap();
    assert_eq!(r.trace.len(), TRACE_LIMIT);
    assert!(r.trace_truncated);
}
