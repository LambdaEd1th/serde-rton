//! Synthetic fields checked against PvZ2 iOS 13.6.3. The enclosing single-key
//! object is ours. All compact offsets are relative to the start of the frame.
use serde_rton::{Value, from_bytes, to_bytes, to_compact_bytes};

fn hex(text: &str) -> Vec<u8> {
    assert!(text.is_ascii() && text.len().is_multiple_of(2));
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

fn object(value: Value) -> Value {
    Value::Object(vec![("k".to_owned(), value)])
}

fn standard(field: &[u8]) -> Vec<u8> {
    [&b"RTON\x01\0\0\0\x90\x01k"[..], field, b"\xffDONE"].concat()
}

fn compact(field: &[u8]) -> Vec<u8> {
    let mut frame = b"RTON\x01\0\x01\0\xb8\xb4\x02\0\0\0k\0".to_vec();
    frame.extend_from_slice(&(20 + field.len() as u32).to_le_bytes());
    frame.extend_from_slice(field);
    frame.extend_from_slice(b"\xffDONE");
    frame
}

fn numbers() -> impl Iterator<Item = (Value, Vec<u8>, Vec<u8>)> {
    include_str!("vectors/numbers.tsv")
        .lines()
        .skip(1)
        .map(|row| {
            let mut fields = row.split('\t');
            let kind = fields.next().unwrap();
            let n = fields.next().unwrap();
            let value = match kind {
                "i32" => Value::Int32(n.parse().unwrap()),
                "u32" => Value::UInt32(n.parse().unwrap()),
                "i64" => Value::Int64(n.parse().unwrap()),
                "u64" => Value::UInt64(n.parse().unwrap()),
                "f32" => Value::Float(n.parse().unwrap()),
                "f64" => Value::Double(n.parse().unwrap()),
                _ => panic!("unknown vector {row}"),
            };
            (
                object(value),
                standard(&hex(fields.next().unwrap())),
                compact(&hex(fields.next().unwrap())),
            )
        })
}

#[test]
fn explicit_numbers_match_both_client_writers() {
    assert_eq!(numbers().count(), 94);
    for (value, plain, runtime) in numbers() {
        assert_eq!(to_bytes(&value).unwrap(), plain, "{value:?}");
        assert_eq!(to_compact_bytes(&value).unwrap(), runtime, "{value:?}");
    }
}

#[test]
fn dynamic_transcoding_keeps_integer_widths() {
    for (value, plain, runtime) in numbers() {
        let decoded = from_bytes::<Value>(&plain).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(to_compact_bytes(&decoded).unwrap(), runtime);
        assert_eq!(from_bytes::<Value>(&runtime).unwrap(), value);
    }
}

#[test]
fn reads_terminated_arrays_with_spare_capacity_and_nested_offsets() {
    for row in include_str!("vectors/arrays.tsv").lines().skip(1) {
        let mut fields = row.split('\t');
        let name = fields.next().unwrap();
        let plain = standard(&hex(fields.next().unwrap()));
        let runtime = compact(&hex(fields.next().unwrap()));
        let value = from_bytes::<Value>(&plain).unwrap();
        assert_eq!(
            serde_rton::transcode_to_compact(&plain).unwrap(),
            runtime,
            "{name}"
        );
        assert_eq!(
            serde_rton::transcode_to_compact(&runtime).unwrap(),
            runtime,
            "{name}"
        );
        assert_eq!(from_bytes::<Value>(&runtime).unwrap(), value, "{name}");
        if matches!(name, "empty" | "boolean" | "nested") {
            assert_eq!(to_compact_bytes(&value).unwrap(), runtime, "{name}");
        }
    }
}

#[test]
fn raw_ids_put_the_parent_first_on_the_wire() {
    for row in include_str!("vectors/rtid.tsv").lines().skip(1).take(2) {
        let mut fields = row.split('\t').skip(1);
        let text = fields.next().unwrap();
        let body = hex(fields.next().unwrap());
        let plain = standard(&[&[0x83][..], &body].concat());
        let runtime = compact(&[&[0xba][..], &body].concat());
        let expected = object(Value::Rtid(text.parse().unwrap()));
        assert_eq!(from_bytes::<Value>(&plain).unwrap(), expected);
        assert_eq!(from_bytes::<Value>(&runtime).unwrap(), expected);
        assert_eq!(to_bytes(&expected).unwrap(), plain);
        assert_eq!(to_compact_bytes(&expected).unwrap(), runtime);
    }
}

#[test]
fn client_json_ids_match_both_subtags() {
    use serde_rton::Pvz2;
    for row in include_str!("vectors/rtid.tsv").lines().skip(1) {
        let mut fields = row.split('\t');
        let name = fields.next().unwrap();
        let text = fields.next().unwrap();
        let body = hex(fields.next().unwrap());
        let plain = if name == "null" {
            standard(&[0x84])
        } else {
            standard(&[&[0x83][..], &body].concat())
        };
        let runtime = compact(&[&[0xba][..], &body].concat());
        let json = format!(r#"{{"k":"{text}"}}"#);
        let Pvz2(tree) = serde_json::from_str::<Pvz2<Value>>(&json).unwrap();
        assert_eq!(to_bytes(&tree).unwrap(), plain, "{name}");
        assert_eq!(to_compact_bytes(&tree).unwrap(), runtime, "{name}");
        for frame in [plain, runtime] {
            let decoded = from_bytes::<Value>(&frame).unwrap();
            assert_eq!(decoded, tree);
            assert_eq!(serde_json::to_string(&Pvz2(&decoded)).unwrap(), json);
        }
    }
}

#[test]
fn double_after_decimal_parsing_matches_client_precision_selection() {
    use serde_rton::Pvz2;
    for row in include_str!("vectors/json-float.tsv").lines().skip(1) {
        let (literal, field) = row.split_once('\t').unwrap();
        let number = literal.parse::<f64>().unwrap();
        // Force the floating branch for inputs such as 0 and 16777217.
        let literal = serde_json::to_string(&number).unwrap();
        let Pvz2(value) = serde_json::from_str::<Pvz2<Value>>(&literal).unwrap();
        assert_eq!(
            to_bytes(&object(value)).unwrap(),
            standard(&hex(field)),
            "{literal}"
        );
    }
}

#[test]
fn client_profile_preserves_duplicates_and_handles_large_integers_without_truncation() {
    use serde_rton::{Pvz2, Rtid};
    let json =
        r#"{"a":-1,"a":[0,1,2147483648,18446744073709551615,-2147483649],"id":"RTID(a.b.c@Box)"}"#;
    let Pvz2(tree) = serde_json::from_str::<Pvz2<Value>>(json).unwrap();
    assert_eq!(
        tree,
        Value::Object(vec![
            ("a".into(), Value::Int32(-1)),
            (
                "a".into(),
                Value::Array(vec![
                    Value::Int32(0),
                    Value::Int32(1),
                    Value::UInt32(2147483648),
                    Value::UInt64(u64::MAX),
                    Value::Int64(-2147483649)
                ])
            ),
            (
                "id".into(),
                Value::Rtid(Rtid::Raw {
                    name: "a.b.c".into(),
                    parent: "Box".into()
                })
            )
        ])
    );
    assert_eq!(serde_json::to_string(&Pvz2(&tree)).unwrap(), json);
    assert_eq!(serde_json::from_str::<Value>("1").unwrap(), Value::UInt8(1));
    assert!(matches!(
        "RTID(a.b.c@Box)".parse::<Rtid>(),
        Ok(Rtid::Uid { .. })
    ));
    assert!(matches!(
        Rtid::from_pvz2_str("RTID(:12.34@99)").unwrap(),
        Rtid::Uid {
            id: 12,
            group: 34,
            obj: 99,
            name: None
        }
    ));
}

#[test]
fn binary_subtags_disambiguate_literal_strings_and_raw_ids() {
    use serde_rton::Rtid;
    #[derive(serde::Deserialize)]
    struct Record {
        k: Rtid,
    }
    let raw = Rtid::Raw {
        name: "1.2.3".into(),
        parent: "Book".into(),
    };
    let value = object(Value::Rtid(raw.clone()));
    for data in [to_bytes(&value).unwrap(), to_compact_bytes(&value).unwrap()] {
        assert_eq!(from_bytes::<Value>(&data).unwrap(), value);
        assert_eq!(from_bytes::<Record>(&data).unwrap().k, raw);
    }
    let literal = object(Value::String("RTID(1.2.3@Book)".into()));
    assert_eq!(
        from_bytes::<Value>(&to_bytes(&literal).unwrap()).unwrap(),
        literal
    );
}

#[test]
fn prefixed_stream_offsets_are_relative_and_fixed_arrays_consume_the_terminator() {
    use std::io::Cursor;
    #[derive(serde::Deserialize)]
    struct Record {
        k: [bool; 2],
    }
    let value = object(Value::Array(vec![Value::Bool(true), Value::Bool(false)]));
    let nested = object(Value::Array(vec![
        Value::String("雪".into()),
        Value::String("雪".into()),
    ]));
    for bytes in [to_bytes(&value).unwrap(), to_compact_bytes(&value).unwrap()] {
        let next = to_compact_bytes(&nested).unwrap();
        let mut stream = Cursor::new([&b"prefix"[..], &bytes, &next, b"suffix"].concat());
        stream.set_position(6);
        let record: Record = serde_rton::from_reader(&mut stream).unwrap();
        assert_eq!(record.k, [true, false]);
        assert_eq!(stream.position(), (6 + bytes.len()) as u64);
        let tree: Value = serde_rton::from_reader(&mut stream).unwrap();
        assert_eq!(tree, nested);
        assert_eq!(stream.position(), (6 + bytes.len() + next.len()) as u64);
    }
}

#[test]
fn excessive_unused_capacity_does_not_require_allocating_the_offset_table() {
    // 2^28 unused slots would require a GiB just for offsets.
    let tiny = standard(&[0x86, 0xfd, 0x80, 0x80, 0x80, 0x80, 0x01, 0xfe]);
    assert_eq!(
        from_bytes::<Value>(&tiny).unwrap(),
        object(Value::Array(vec![]))
    );
    assert!(matches!(
        serde_rton::transcode_to_compact(&tiny),
        Err(serde_rton::Error::ArrayOverflow)
    ));
}

#[test]
fn rejects_inconsistent_compact_offsets_and_incomplete_payloads() {
    let frame = compact(&hex("b9fd030000002a0000002d0000000000000000000000bc01fe"));
    for i in [26, 30, 34, 38] {
        let mut invalid = frame.clone();
        invalid[i] += 1;
        assert!(from_bytes::<Value>(&invalid).is_err());
    }
    for i in 0..frame.len() {
        assert!(from_bytes::<Value>(&frame[..i]).is_err());
    }
    let old = compact(&hex("b9fd010000002200000024000000bc01"));
    assert_eq!(
        from_bytes::<Value>(&old).unwrap(),
        object(Value::Array(vec![Value::Bool(true)]))
    );
}

#[test]
fn legacy_nested_arrays_leave_the_outer_end_marker_for_their_parent() {
    let frame = compact(&hex("b9fd01000000220000002d000000b9fd000000002c000000fe"));
    let value = object(Value::Array(vec![Value::Array(vec![])]));
    assert_eq!(from_bytes::<Value>(&frame).unwrap(), value);
    assert_eq!(
        serde_rton::transcode_to_compact(&frame).unwrap(),
        to_compact_bytes(&value).unwrap()
    );
}

#[test]
fn typed_ids_and_generic_strings_keep_their_non_client_text_conventions() {
    use serde_rton::Rtid;
    #[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
    struct Row {
        k: Option<Rtid>,
    }
    #[derive(serde::Deserialize)]
    struct Label {
        k: String,
    }

    let uid = Rtid::Uid {
        id: 12,
        group: 34,
        obj: 0xabcd,
        name: None,
    };
    let label = "RTID(c.22.0000abcd@)";
    assert_eq!(serde_json::to_string(&uid).unwrap(), format!("\"{label}\""));
    assert_eq!(
        serde_json::from_str::<Rtid>(&serde_json::to_string(&uid).unwrap()).unwrap(),
        uid
    );
    let row = Row { k: Some(uid) };
    let plain = to_bytes(&row).unwrap();
    let compact = serde_rton::transcode_to_compact(&plain).unwrap();
    for source in [plain, compact] {
        assert_eq!(from_bytes::<Row>(&source).unwrap(), row);
        assert_eq!(from_bytes::<Label>(&source).unwrap().k, label);
    }
}

#[test]
fn typed_arrays_and_tuples_use_sequence_framing_outside_rtids() {
    #[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
    struct Row {
        fixed: [u8; 3],
        pair: (bool, u32),
        after: bool,
    }
    let row = Row {
        fixed: [1, 2, 3],
        pair: (true, 42),
        after: false,
    };
    let data = to_bytes(&row).unwrap();
    assert_eq!(from_bytes::<Row>(&data).unwrap(), row);
    assert_eq!(
        from_bytes::<Row>(&serde_rton::transcode_to_compact(&data).unwrap()).unwrap(),
        row
    );
}

#[test]
fn mixed_header_keeps_the_declared_encoding() {
    use serde_rton::FileVersion;
    let mut data = compact(&[0xbc, 1]);
    assert_eq!(
        FileVersion::from_header(&data).unwrap(),
        FileVersion::Compact
    );
    data[6] = 0;
    assert_eq!(
        FileVersion::from_header(&data).unwrap(),
        FileVersion::Standard
    );
    assert_eq!(FileVersion::Standard.root_offset(data[8]).unwrap(), 9);
    assert_eq!(
        from_bytes::<Value>(&data).unwrap(),
        object(Value::Bool(true))
    );
    assert!(FileVersion::Compact.root_offset(0x90).is_err());
    assert!(FileVersion::from_header(&data[..7]).is_err());
}

#[test]
fn incomplete_blob_text_remains_editable() {
    use serde_rton::{BinaryBlob, Pvz2};
    assert!(r#"$BINARY("0", 0)"#.parse::<BinaryBlob>().is_err());
    let text = r#""$BINARY(\"0\", 0)""#;
    let Pvz2(value) = serde_json::from_str::<Pvz2<Value>>(text).unwrap();
    assert!(matches!(value, Value::String(_)));
    let text = r#""$BINARY(\"FF\", 1)""#;
    let Pvz2(value) = serde_json::from_str::<Pvz2<Value>>(text).unwrap();
    assert_eq!(value, Value::Binary(BinaryBlob(vec![255])));
}
