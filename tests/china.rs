//! Synthetic, plaintext standard-to-Indexed cases from the China iOS
//! 4.3.42.3 converter. No game files are needed to run these tests.
use serde::Deserialize;
use serde_rton::{
    BinaryBlob, BinaryField, Error, FileVersion, Frame, Rtid, Value,
    china::{self, Issue},
    from_bytes, to_bytes, to_indexed_bytes, transcode_to_indexed,
};

fn frame(header: &[u8], body: &str) -> Vec<u8> {
    assert!(body.is_ascii() && body.len().is_multiple_of(2));
    let mut bytes = header.to_vec();
    for i in (0..body.len()).step_by(2) {
        bytes.push(u8::from_str_radix(&body[i..i + 2], 16).unwrap());
    }
    bytes.extend_from_slice(b"DONE");
    bytes
}

fn standard(body: &str) -> Vec<u8> {
    frame(b"RTON\x01\0\0\0", body)
}

fn field(body: &[u8]) -> Vec<u8> {
    [b"RTON\x01\0\0\0\x90\x01k" as &[u8], body, b"\xffDONE"].concat()
}

fn object(value: Value) -> Value {
    Value::Object(vec![("k".into(), value)])
}

#[test]
fn matches_china_converter_and_distinguishes_invalid_framing_from_regional_limits() {
    for line in include_str!("vectors/china.tsv").lines().skip(1) {
        let mut parts = line.split('\t');
        let name = parts.next().unwrap();
        let source = standard(parts.next().unwrap());
        let expected = parts.next().unwrap();
        if matches!(name, "root/explicit-root" | "root/bare-null-id") {
            assert_eq!(expected, "reject");
            assert!(from_bytes::<Value>(&source).is_err());
            assert!(transcode_to_indexed(&source).is_err());
            assert!(china::transcode_to_indexed(&source).is_err());
            continue;
        }
        let tree = from_bytes::<Value>(&source).unwrap();
        let indexed = transcode_to_indexed(&source).unwrap();
        assert_eq!(from_bytes::<Value>(&indexed).unwrap(), tree, "{name}");
        let actual = china::transcode_to_indexed(&source);
        if expected == "reject" {
            assert!(matches!(actual, Err(Error::China(_))), "{name}");
            assert!(china::validate_frame(&source).is_err());
            let canonical = to_bytes(&tree).unwrap();
            china::validate_frame(&canonical).unwrap();
        } else {
            let client = frame(b"RTON\x01\0\x01\0", expected);
            assert_eq!(actual.unwrap(), client, "{name}");
            if !matches!(name, "wire/zero-uid" | "wire/empty-table") {
                assert_eq!(indexed, client, "{name}");
            }
            assert_eq!(transcode_to_indexed(&client).unwrap(), client, "{name}");
        }
    }
}

#[test]
fn raw_block_data_survives_independent_descriptions_markers_and_text() {
    for description in ["", "img", "FF", "0102", "Café", "\0"] {
        for marker in [0, 1, 0xff] {
            let block =
                BinaryField::new(marker, description.into(), BinaryBlob(vec![1, 2])).unwrap();
            assert_eq!(block.standard_marker(), Some(marker));
            assert_eq!(block.opaque_indexed_tag(), None);
            assert_eq!(block.description(), Some(description));
            let tree = if marker == 0 && description == "0102" {
                object(Value::Binary(block.data))
            } else {
                object(Value::BinaryField(Box::new(block)))
            };
            let bytes = to_bytes(&tree).unwrap();
            assert_eq!(from_bytes::<Value>(&bytes).unwrap(), tree);
            let json = serde_json::to_string(&tree).unwrap();
            let parsed: Value = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, tree);
            assert_eq!(to_bytes(&parsed).unwrap(), bytes);
            let yaml = yaml_serde::to_string(&tree).unwrap();
            let parsed: Value = yaml_serde::from_str(&yaml).unwrap();
            assert_eq!(parsed, tree);
            let indexed = to_indexed_bytes(&tree).unwrap();
            let mut normalized = bytes.clone();
            normalized[12] = 0; // Indexed has no standard marker slot.
            assert_eq!(
                to_bytes(&from_bytes::<Value>(&indexed).unwrap()).unwrap(),
                normalized
            );
        }
    }
    assert!(BinaryField::new(0, "雪".into(), BinaryBlob(vec![])).is_err());
}

#[test]
fn bytes_visitors_get_the_raw_region_even_when_the_label_looks_like_hex() {
    struct Bytes(Vec<u8>);
    impl<'de> Deserialize<'de> for Bytes {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct Visitor;
            impl serde::de::Visitor<'_> for Visitor {
                type Value = Bytes;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("raw bytes")
                }
                fn visit_byte_buf<E>(self, bytes: Vec<u8>) -> Result<Bytes, E> {
                    Ok(Bytes(bytes))
                }
            }
            d.deserialize_byte_buf(Visitor)
        }
    }
    #[derive(Deserialize)]
    struct Doc {
        k: Bytes,
    }
    let src = field(b"\x87\x01\x04ABCD\x02\x01\x02");
    for bytes in [&src, &transcode_to_indexed(&src).unwrap()] {
        assert_eq!(from_bytes::<Doc>(bytes).unwrap().k.0, [1, 2]);
    }
    let truncated = field(b"\x87\x01\x04ABCD\xff\xff\xff\xff\x0f");
    assert!(from_bytes::<Value>(&truncated).is_err());
}

#[test]
fn opaque_indexed_blocks_never_invent_a_description() {
    let source = frame(
        b"RTON\x01\0\x01\0",
        "b8b4020000006b001c000000bbcc02000000aabbff",
    );
    let tree = from_bytes::<Value>(&source).unwrap();
    let field = BinaryField::opaque_indexed(0xcc, BinaryBlob(vec![0xaa, 0xbb])).unwrap();
    assert_eq!(field.standard_marker(), None);
    assert_eq!(field.opaque_indexed_tag(), Some(0xcc));
    assert_eq!(field.description(), None);
    assert_eq!(tree, object(Value::BinaryField(Box::new(field))));
    for tag in [0xb0, 0xb1] {
        assert!(BinaryField::opaque_indexed(tag, BinaryBlob(vec![])).is_err());
    }
    assert_eq!(to_indexed_bytes(&tree).unwrap(), source);
    assert!(to_bytes(&tree).is_err());
    let label = serde_json::to_string(&tree).unwrap();
    let parsed: Value = serde_json::from_str(&label).unwrap();
    assert_eq!(parsed, tree);
    for malformed in [
        r#"$BINARY("FF", 2, 0, "41")"#,
        r#"$BINARY("00", 1, 256, "")"#,
        r#"$BINARY("00", 1, 0, "A")"#,
        r#"$BINARY("", 0, 176, null)"#,
    ] {
        assert!(malformed.parse::<BinaryField>().is_err());
        let value: Value = serde_json::from_value(serde_json::json!(malformed)).unwrap();
        assert_eq!(value, Value::String(malformed.to_owned()));
    }
}

#[test]
fn literal_keys_and_values_are_distinct_from_typed_references() {
    let tree = Value::Object(vec![
        ("RTID(0)".into(), Value::String("RTID(0)".into())),
        ("*".into(), Value::String("*".into())),
        ("null".into(), Value::Rtid(Rtid::Null)),
    ]);
    let standard = to_bytes(&tree).unwrap();
    assert_eq!(
        &standard[8..],
        b"\x90\x07RTID(0)\x91\0\x90\x01*\x91\x01\x90\x04null\x84\xffDONE"
    );
    assert_eq!(from_bytes::<Value>(&standard).unwrap(), tree);
    let text: Value = serde_json::from_str(r#"{"RTID(0)":"RTID(0)"}"#).unwrap();
    assert_eq!(
        text,
        Value::Object(vec![("RTID(0)".into(), Value::Rtid(Rtid::Null))])
    );
    china::validate_frame(&standard).unwrap();
}

#[test]
fn option_handles_all_null_tags_and_does_not_consume_the_next_value() {
    #[derive(Deserialize)]
    struct Doc {
        k: Option<Rtid>,
        z: bool,
    }
    for (body, null) in [
        ("84", true),
        ("8300", true),
        ("ba00", true),
        ("8301220ccdab0000", false),
        ("ba01220ccdab0000", false),
    ] {
        let source = standard(&format!("90016b{body}90017a01ff"));
        let doc = from_bytes::<Doc>(&source).unwrap();
        assert_eq!(doc.k.is_none(), null);
        assert!(doc.z);
    }
    for truncated in [0x83, 0xba] {
        let mut source = field(&[truncated]);
        source.truncate(12);
        assert!(from_bytes::<Doc>(&source).is_err());
    }
}

#[test]
fn china_checks_both_uid_components_without_truncating_the_generic_form() {
    let limit = u64::from(u32::MAX);
    for (slot, generation) in [
        (limit, limit),
        (limit + 1, 1),
        (0, limit + 1),
        (u64::MAX, u64::MAX),
    ] {
        let tree = Value::Object(vec![
            ("dup".into(), Value::Bool(true)),
            (
                "dup".into(),
                Value::Array(vec![Value::Rtid(Rtid::Uid {
                    table_name: Some("Book".into()),
                    slot,
                    generation,
                    stamp: u32::MAX,
                })]),
            ),
        ]);
        let source = to_bytes(&tree).unwrap();
        assert_eq!(from_bytes::<Value>(&source).unwrap(), tree);
        let runtime = transcode_to_indexed(&source).unwrap();
        assert_eq!(from_bytes::<Value>(&runtime).unwrap(), tree);
        let result = china::transcode_to_indexed(&source);
        let path = "$[\"dup\"]#2[0]".to_owned();
        if slot > limit {
            assert!(
                matches!(result, Err(Error::China(Issue::UidSlotOutOfRange {value, path:p})) if value == slot && p == path)
            );
        } else if generation > limit {
            assert!(
                matches!(result, Err(Error::China(Issue::UidGenerationOutOfRange {value, path:p})) if value == generation && p == path)
            );
        } else {
            assert_eq!(result.unwrap(), runtime);
        }
    }
}

#[test]
fn china_diagnostics_leave_nested_text_values_unchanged() {
    let text = r#"{
        "k": [1, 1.5, 0.1, {"id": "RTID(:12.34@99)", "data": "$BINARY(\"01\", 1)"}],
        "k": -1
    }"#;
    let plain: Value = serde_json::from_str(text).unwrap();
    let checked: china::Text = serde_json::from_str(text).unwrap();
    assert!(checked.has_runtime_handle_syntax);
    assert_eq!(checked.value, plain);
    let yaml = yaml_serde::to_string(&plain).unwrap();
    let checked: china::Text = yaml_serde::from_str(&yaml).unwrap();
    assert!(checked.has_runtime_handle_syntax);
    assert_eq!(checked.value, plain);
}

#[test]
fn syntax_advisories_preserve_ambiguous_aliases_and_flag_runtime_handles() {
    for name in ["RTID(1Hero@Book)", "RTID(Leaf@)", "RTID(12.34.0000abcd@)"] {
        let doc: china::Text = serde_json::from_value(serde_json::json!({"id":name})).unwrap();
        assert!(!doc.has_runtime_handle_syntax);
        assert!(matches!(
            china::first_warning(&doc.value),
            Some(Issue::AmbiguousRtid { .. })
        ));
        assert_eq!(serde_json::to_value(&doc.value).unwrap()["id"], name);
        china::validate_value(&doc.value).unwrap();
    }
    let raw = r#"{"k":"RTID(\u003a1.2)"}"#;
    let doc: china::Text = serde_json::from_str(raw).unwrap();
    assert!(doc.has_runtime_handle_syntax);
    assert_eq!(doc.value, object(Value::Rtid(Rtid::Null)));
    let ordinary: china::Text =
        serde_json::from_str(r#"{"RTID(:1.2)":"literal RTID(:1.2)"}"#).unwrap();
    assert!(!ordinary.has_runtime_handle_syntax);
    assert!(china::diagnostic(&ordinary.value).is_none());
}

#[test]
fn reports_framing_problems_at_the_actual_byte_offsets() {
    for (body, expected) in [
        (
            "90016b920101e4b8adff",
            Issue::WideByteLengthMismatch {
                offset: 14,
                declared: 1,
                actual: 3,
            },
        ),
        (
            "90016b86fd0186fd0201fefeff",
            Issue::ArrayCountMismatch {
                offset: 18,
                declared: 2,
                actual: 1,
            },
        ),
    ] {
        let frame = Frame::from_bytes(&standard(body)).unwrap();
        assert_eq!(frame.china_layout_issue(), Some(&expected));
        assert!(frame.to_indexed().is_ok());
        assert!(frame.validate_china().is_err());
        let output = frame
            .encode_edited(frame.value(), FileVersion::Standard)
            .unwrap();
        china::validate_frame(&output).unwrap();
    }
    assert!(
        china::validate_frame(&to_indexed_bytes(&object(Value::Bool(false))).unwrap()).is_err()
    );
    assert!(china::validate_value(&Value::Array(Vec::new())).is_err());
}

#[test]
fn surrogate_pairs_normalize_to_utf8_without_reinterpreting_narrow_or_rtid_bytes() {
    let wide = field(b"\x92\x04\x08A\xed\xa0\xbd\xed\xb8\x80Z");
    let value = from_bytes::<Value>(&wide).unwrap();
    assert_eq!(value, object(Value::String("A😀Z".into())));
    assert_eq!(
        to_bytes(&value).unwrap(),
        field(b"\x92\x03\x06A\xf0\x9f\x98\x80Z")
    );
    let narrow = field(b"\x90\x03\xe4\xb8\xad");
    assert_eq!(
        from_bytes::<Value>(&narrow).unwrap(),
        object(Value::String("\u{e4}\u{b8}\u{ad}".into()))
    );
    for broken in [
        &b"\x82\x01\x03\xed\xa0\xbd"[..],
        b"\x92\x01\x03\xed\xb8\x80",
        b"\x92\x02\x06\xed\xb8\x80\xed\xa0\xbd",
        b"\x92\x02\x06\xed\xa0\xbd\xed\xa0\xbd",
        b"\x92\x02\x06\xed\xa0\xbd\xed\xb8\x7f",
        b"\x92\x01\x06\xed\xa0\xbd\xed\xb8\x80",
        b"\x92\x02\x06\xed\xa0\xbd\xed",
        b"\x83\x03\x02\x06\xed\xa0\xbd\xed\xb8\x80\x01\x01A",
    ] {
        assert!(from_bytes::<Value>(&field(broken)).is_err(), "{broken:x?}");
    }
}

#[test]
fn wide_indexed_preserves_interior_nul_and_a_real_final_nul() {
    for text in ["中\0Z", "中\0", "\0中\0\0"] {
        let tree = object(Value::String(text.into()));
        assert!(matches!(
            china::diagnostic(&tree),
            Some(Issue::EmbeddedNul { .. })
        ));
        let indexed = to_indexed_bytes(&tree).unwrap();
        assert_eq!(from_bytes::<Value>(&indexed).unwrap(), tree);
        assert_eq!(transcode_to_indexed(&indexed).unwrap(), indexed);
    }
}

#[test]
fn editing_a_sibling_does_not_merge_tables_or_shift_hints_after_a_splice() {
    let frame = Frame::from_bytes(&standard("90016b86fd01900141fe92010141930090017a00ff")).unwrap();
    let mut tree = frame.value().clone();
    let Value::Object(entries) = &mut tree else {
        panic!()
    };
    entries[0].1 = Value::Array(vec![Value::String("a".into()), Value::String("b".into())]);
    entries[2].1 = Value::Bool(true);
    let expected = standard("90016b86fd02900161900162fe92010141930090017a01ff");
    assert_eq!(
        frame.encode_edited(&tree, FileVersion::Standard).unwrap(),
        expected
    );
    assert_eq!(
        frame.encode_edited(&tree, FileVersion::Indexed).unwrap(),
        transcode_to_indexed(&expected).unwrap()
    );
    let Value::Object(entries) = &mut tree else {
        panic!()
    };
    entries[1].1 = Value::String("b".into());
    let output = frame.encode_edited(&tree, FileVersion::Standard).unwrap();
    assert_eq!(
        output,
        standard("90016b86fd02900161900162fe92010141910290017a01ff")
    );
}

#[test]
fn the_checked_profile_distinguishes_the_frame_version_from_the_root_type() {
    assert_eq!(
        china::validate_value(&Value::Array(Vec::new())),
        Err(Issue::ExpectedObjectRoot)
    );
    let bytes = to_indexed_bytes(&object(Value::Bool(true))).unwrap();
    assert!(matches!(
        china::validate_frame(&bytes),
        Err(Error::China(Issue::ExpectedStandardFrame))
    ));
}
