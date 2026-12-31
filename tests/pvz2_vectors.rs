//! Synthetic fields checked against PvZ2 iOS 13.6.3. The enclosing single-key
//! object is ours. All indexed offsets are relative to the start of the frame.
use serde_rton::{Value, from_bytes, to_bytes, to_indexed_bytes};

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

fn indexed(field: &[u8]) -> Vec<u8> {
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
                indexed(&hex(fields.next().unwrap())),
            )
        })
}

#[test]
fn explicit_numbers_match_both_client_writers() {
    assert_eq!(numbers().count(), 94);
    for (value, plain, runtime) in numbers() {
        assert_eq!(to_bytes(&value).unwrap(), plain, "{value:?}");
        assert_eq!(to_indexed_bytes(&value).unwrap(), runtime, "{value:?}");
    }
}

#[test]
fn dynamic_transcoding_keeps_integer_widths() {
    for (value, plain, runtime) in numbers() {
        let decoded = from_bytes::<Value>(&plain).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(to_indexed_bytes(&decoded).unwrap(), runtime);
        assert_eq!(from_bytes::<Value>(&runtime).unwrap(), value);
    }
}

#[test]
fn indexed_writers_match_the_client_frame_for_a_boolean_array() {
    use serde_rton::{FileVersion, Frame, china, decode_and_index, to_indexed_writer};

    // {"x":[true,false]} has element offsets 38 and 40. Both the array
    // end slot and the key's value-end offset point just past FE at 43.
    let standard = hex("52544f4e0100000090017886fd020100feff444f4e45");
    let indexed = hex(concat!(
        "52544f4e01000100b8b40200000078002b000000",
        "b9fd0200000026000000280000002b000000bc01bc00feff444f4e45",
    ));

    let frame = Frame::from_bytes(&standard).unwrap();
    assert_eq!(frame.version(), FileVersion::Standard);
    assert_eq!(frame.to_indexed().unwrap(), indexed);
    let (tree, bytes) = decode_and_index(&standard).unwrap();
    assert_eq!(bytes, indexed);
    assert_eq!(to_bytes(&tree).unwrap(), standard);
    assert_eq!(to_indexed_bytes(&tree).unwrap(), indexed);
    let mut output = Vec::new();
    to_indexed_writer(&mut output, &tree).unwrap();
    assert_eq!(output, indexed);
    assert_eq!(china::transcode_to_indexed(&standard).unwrap(), indexed);
    let loaded = Frame::from_bytes(&indexed).unwrap();
    assert_eq!(loaded.version(), FileVersion::Indexed);
    assert_eq!(loaded.value(), &tree);
}

#[test]
fn reads_terminated_arrays_with_spare_capacity_and_nested_offsets() {
    for row in include_str!("vectors/arrays.tsv").lines().skip(1) {
        let mut fields = row.split('\t');
        let name = fields.next().unwrap();
        let plain = standard(&hex(fields.next().unwrap()));
        let runtime = indexed(&hex(fields.next().unwrap()));
        let value = from_bytes::<Value>(&plain).unwrap();
        assert_eq!(
            serde_rton::transcode_to_indexed(&plain).unwrap(),
            runtime,
            "{name}"
        );
        assert_eq!(
            serde_rton::transcode_to_indexed(&runtime).unwrap(),
            runtime,
            "{name}"
        );
        assert_eq!(from_bytes::<Value>(&runtime).unwrap(), value, "{name}");
        if matches!(name, "empty" | "boolean" | "nested") {
            assert_eq!(to_indexed_bytes(&value).unwrap(), runtime, "{name}");
        }
    }
}

#[test]
fn aliases_put_the_table_first_on_the_wire() {
    for row in include_str!("vectors/rtid.tsv").lines().skip(1).take(2) {
        let mut fields = row.split('\t').skip(1);
        let text = fields.next().unwrap();
        let body = hex(fields.next().unwrap());
        let plain = standard(&[&[0x83][..], &body].concat());
        let runtime = indexed(&[&[0xba][..], &body].concat());
        let expected = object(Value::Rtid(text.parse().unwrap()));
        assert_eq!(from_bytes::<Value>(&plain).unwrap(), expected);
        assert_eq!(from_bytes::<Value>(&runtime).unwrap(), expected);
        assert_eq!(to_bytes(&expected).unwrap(), plain);
        assert_eq!(to_indexed_bytes(&expected).unwrap(), runtime);
    }
}

#[test]
fn client_json_ids_match_both_subtags() {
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
        let runtime = indexed(&[&[0xba][..], &body].concat());
        let json = format!(r#"{{"k":"{text}"}}"#);
        let tree: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(to_bytes(&tree).unwrap(), plain, "{name}");
        assert_eq!(to_indexed_bytes(&tree).unwrap(), runtime, "{name}");
        for frame in [plain, runtime] {
            let decoded = from_bytes::<Value>(&frame).unwrap();
            assert_eq!(decoded, tree);
            assert_eq!(serde_json::to_string(&decoded).unwrap(), json);
        }
    }
}

#[test]
fn double_after_decimal_parsing_matches_client_precision_selection() {
    for row in include_str!("vectors/json-float.tsv").lines().skip(1) {
        let (literal, field) = row.split_once('\t').unwrap();
        let number = literal.parse::<f64>().unwrap();
        // Force the floating branch for inputs such as 0 and 16777217.
        let literal = serde_json::to_string(&number).unwrap();
        let value: Value = serde_json::from_str(&literal).unwrap();
        assert_eq!(
            to_bytes(&object(value)).unwrap(),
            standard(&hex(field)),
            "{literal}"
        );
    }
}

#[test]
fn value_preserves_duplicates_and_handles_large_integers_without_truncation() {
    use serde_rton::Rtid;
    let json =
        r#"{"a":-1,"a":[0,1,2147483648,18446744073709551615,-2147483649],"id":"RTID(a.b.c@Box)"}"#;
    let tree: Value = serde_json::from_str(json).unwrap();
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
                Value::Rtid(Rtid::Alias {
                    alias: "a.b.c".into(),
                    table: "Box".into()
                })
            )
        ])
    );
    assert_eq!(serde_json::to_string(&tree).unwrap(), json);
    assert!(matches!(
        "RTID(a.b.c@Box)".parse::<Rtid>(),
        Ok(Rtid::Alias { .. })
    ));
    assert_eq!(
        Rtid::from_pvz2_str("RTID(:12.34@99)").unwrap(),
        Rtid::Alias {
            alias: ":12.34".into(),
            table: "99".into()
        }
    );
}

#[test]
fn text_selects_client_numbers_at_signed_and_unsigned_boundaries() {
    let input = "[
        -9223372036854775808, -2147483649, -2147483648, -1, 0, 1, 2147483647,
        2147483648, 4294967295, 4294967296, 9223372036854775807,
        9223372036854775808, 18446744073709551615, 1.5, 0.1
    ]";
    let expected = Value::Array(vec![
        Value::Int64(i64::MIN),
        Value::Int64(-2_147_483_649),
        Value::Int32(i32::MIN),
        Value::Int32(-1),
        Value::Int32(0),
        Value::Int32(1),
        Value::Int32(i32::MAX),
        Value::UInt32(2_147_483_648),
        Value::UInt32(u32::MAX),
        Value::UInt64(4_294_967_296),
        Value::UInt64(i64::MAX as u64),
        Value::UInt64(1 << 63),
        Value::UInt64(u64::MAX),
        Value::Float(1.5),
        Value::Double(0.1),
    ]);
    assert_eq!(serde_json::from_str::<Value>(input).unwrap(), expected);
    assert_eq!(yaml_serde::from_str::<Value>(input).unwrap(), expected);
    let toml: Value = toml::from_str(&format!("k = {input}")).unwrap();
    assert_eq!(toml, object(expected));
}

#[test]
fn binary_strings_keep_literal_block_syntax_while_text_imports_the_payload() {
    use serde_rton::BinaryBlob;
    let label = r#"$BINARY("FF", 1)"#;
    let literal = Value::Object(vec![(label.into(), Value::String(label.into()))]);
    for frame in [
        to_bytes(&literal).unwrap(),
        to_indexed_bytes(&literal).unwrap(),
    ] {
        assert_eq!(from_bytes::<Value>(&frame).unwrap(), literal);
    }
    let json = serde_json::to_string(&literal).unwrap();
    let parsed: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        parsed,
        Value::Object(vec![(label.into(), Value::Binary(BinaryBlob(vec![0xff])))])
    );
    let typed: std::collections::BTreeMap<String, String> = serde_json::from_str(&json).unwrap();
    assert_eq!(typed[label], label);
}

#[test]
fn binary_subtags_disambiguate_literal_strings_and_aliases() {
    use serde_rton::Rtid;
    #[derive(serde::Deserialize)]
    struct Record {
        k: Rtid,
    }
    let alias = Rtid::Alias {
        alias: "1.2.3".into(),
        table: "Book".into(),
    };
    let value = object(Value::Rtid(alias.clone()));
    for data in [to_bytes(&value).unwrap(), to_indexed_bytes(&value).unwrap()] {
        assert_eq!(from_bytes::<Value>(&data).unwrap(), value);
        assert_eq!(from_bytes::<Record>(&data).unwrap().k, alias);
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
    for bytes in [to_bytes(&value).unwrap(), to_indexed_bytes(&value).unwrap()] {
        let next = to_indexed_bytes(&nested).unwrap();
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
        serde_rton::transcode_to_indexed(&tiny),
        Err(serde_rton::Error::ArraySpareSlotBudgetExceeded)
    ));
}

#[test]
fn rejects_inconsistent_indexed_offsets_and_incomplete_payloads() {
    let frame = indexed(&hex("b9fd030000002a0000002d0000000000000000000000bc01fe"));
    for i in [26, 30, 34, 38] {
        let mut invalid = frame.clone();
        invalid[i] += 1;
        assert!(from_bytes::<Value>(&invalid).is_err());
    }
    for i in 0..frame.len() {
        assert!(from_bytes::<Value>(&frame[..i]).is_err());
    }
}

#[test]
fn indexed_arrays_require_their_own_end_marker() {
    for body in [
        "b9fd000000001e000000",                               // empty
        "b9fd010000002200000024000000bc01",                   // full
        "b9fd01000000220000002d000000b9fd000000002c000000fe", // one FE for two arrays
        "b9fd01000000220000002d000000b9fd000000002d000000fe", // no outer FE
    ] {
        let frame = indexed(&hex(body));
        assert!(from_bytes::<Value>(&frame).is_err(), "{body}");
        assert!(serde_rton::transcode_to_indexed(&frame).is_err(), "{body}");
    }
}

#[test]
fn typed_and_generic_ids_share_the_client_text_convention() {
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
        generation: 12,
        slot: 34,
        stamp: 0xabcd,
        table_name: None,
    };
    let label = "RTID(12.34.0000abcd@.)";
    assert_eq!(uid.to_string(), label);
    assert_eq!(label.parse::<Rtid>().unwrap(), uid);
    assert!(label.parse::<serde_rton::RuntimeHandle>().is_err());
    let json = format!("\"{label}\"");
    assert_eq!(
        serde_json::from_str::<Value>(&json).unwrap(),
        Value::Rtid(uid.clone())
    );
    assert_eq!(serde_json::to_string(&uid).unwrap(), json);
    assert_eq!(
        serde_json::from_str::<Rtid>(&serde_json::to_string(&uid).unwrap()).unwrap(),
        uid
    );
    let row = Row { k: Some(uid) };
    let plain = to_bytes(&row).unwrap();
    let indexed = serde_rton::transcode_to_indexed(&plain).unwrap();
    for source in [plain, indexed] {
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
        from_bytes::<Row>(&serde_rton::transcode_to_indexed(&data).unwrap()).unwrap(),
        row
    );
}

#[test]
fn frame_root_must_match_the_version() {
    use serde_rton::{FileVersion, Frame};
    let data = indexed(&[0xbc, 1]);
    assert_eq!(
        FileVersion::from_header(&data).unwrap(),
        FileVersion::Indexed
    );
    assert_eq!(FileVersion::Indexed.root_members_offset(0xb8).unwrap(), 9);
    assert_eq!(FileVersion::Standard.root_members_offset(0xff).unwrap(), 8);
    assert!(FileVersion::from_header(&data[..7]).is_err());
    for (version, marker) in [
        (FileVersion::Standard, 0x85),
        (FileVersion::Standard, 0xb8),
        (FileVersion::Indexed, 0x85),
        (FileVersion::Indexed, 0x90),
        (FileVersion::Indexed, 0xff),
    ] {
        assert!(version.root_members_offset(marker).is_err());
        let mut frame = data.clone();
        frame[6] = u8::from(version == FileVersion::Indexed);
        frame[8] = marker;
        assert!(from_bytes::<Value>(&frame).is_err());
        assert!(Frame::from_bytes(&frame).is_err());
    }
    let mut plain = standard(&[1]);
    plain.insert(8, 0x85);
    assert!(from_bytes::<Value>(&plain).is_err());
    assert!(from_bytes::<Option<Value>>(b"RTON\x01\0\0\0\x84DONE").is_err());
}

#[test]
fn keys_are_checked_before_deserializing_into_a_string_or_typed_map() {
    use serde_rton::{Error, Frame, from_reader};
    use std::{collections::BTreeMap, io::Cursor};
    for (prefix, tag) in [
        (&b"RTON\x01\0\0\0"[..], 0x84),
        (b"RTON\x01\0\0\0", 0x83),
        (b"RTON\x01\0\0\0", 0x20),
        (b"RTON\x01\0\x01\0\xb8", 0x02),
        (b"RTON\x01\0\0\0", 0x01),
        (b"RTON\x01\0\0\0", 0xb0),
        (b"RTON\x01\0\0\0\x90\x01k\x85", 0x84),
        (b"RTON\x01\0\x01\0\xb8", 0xba),
        (b"RTON\x01\0\x01\0\xb8", 0x90),
    ] {
        let frame = [prefix, &[tag], b"\x01\xffDONE"].concat();
        let invalid = |e| {
            matches!(e, Error::InvalidKey { offset, tag: t }
            if offset as usize == prefix.len() && tag == t)
        };
        assert!(invalid(from_bytes::<Value>(&frame).unwrap_err()));
        assert!(invalid(Frame::from_bytes(&frame).unwrap_err()));
        let mut stream = Cursor::new([&b"prefix"[..], &frame].concat());
        stream.set_position(6);
        assert!(invalid(from_reader::<_, Value>(&mut stream).unwrap_err()));
    }
    assert!(from_bytes::<BTreeMap<bool, bool>>(b"RTON\x01\0\0\0\x01\0\xffDONE").is_err());
    let value = object(object(Value::Bool(true)));
    for bytes in [to_bytes(&value).unwrap(), to_indexed_bytes(&value).unwrap()] {
        assert_eq!(from_bytes::<Value>(&bytes).unwrap(), value);
    }
}

#[test]
fn standard_asterisk_keys_do_not_consume_string_table_slots() {
    use serde_rton::{FileVersion, Frame};
    use std::collections::BTreeMap;

    // The key shorthand precedes the first Latin-1 definition. Index 0
    // still resolves to "k" inside the nested object.
    let source = b"RTON\x01\0\0\0\x02\x01\x90\x01k\x85\x02\x91\0\xff\xffDONE";
    let frame = Frame::from_bytes(source).unwrap();
    assert_eq!(
        frame.value(),
        &Value::Object(vec![
            ("*".into(), Value::Bool(true)),
            (
                "k".into(),
                Value::Object(vec![("*".into(), Value::String("k".into()))])
            ),
        ])
    );
    assert_eq!(
        frame
            .encode_edited(frame.value(), FileVersion::Standard)
            .unwrap(),
        source
    );
    assert_eq!(
        from_bytes::<Value>(&frame.to_indexed().unwrap()).unwrap(),
        *frame.value()
    );

    let map = from_bytes::<BTreeMap<String, bool>>(b"RTON\x01\0\0\0\x02\x01\xffDONE").unwrap();
    assert_eq!(map.get("*"), Some(&true));
}

#[test]
fn edited_asterisk_keys_keep_their_form_only_while_the_key_matches() {
    use serde_rton::{FileVersion, Frame};

    let frame = Frame::from_bytes(b"RTON\x01\0\0\0\x02\x02\xffDONE").unwrap();
    let mut edited = Value::Object(vec![("*".into(), Value::Bool(false))]);
    assert_eq!(
        frame.encode_edited(&edited, FileVersion::Standard).unwrap(),
        b"RTON\x01\0\0\0\x02\x00\xffDONE"
    );
    let Value::Object(entries) = &mut edited else {
        unreachable!()
    };
    entries[0].0 = "renamed".into();
    assert_eq!(
        frame.encode_edited(&edited, FileVersion::Standard).unwrap(),
        to_bytes(&edited).unwrap()
    );
}

#[test]
fn map_writers_only_emit_string_keys() {
    use serde::{Serialize, Serializer, ser::SerializeMap};
    use serde_rton::{DirectStr, Rtid};

    struct Entry<K>(K);
    impl<K: Serialize> Serialize for Entry<K> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(1))?;
            map.serialize_entry(&self.0, &true)?;
            map.end()
        }
    }

    assert!(to_bytes(&Entry(Rtid::Null)).is_err());
    assert!(
        to_bytes(&Entry(Rtid::Alias {
            alias: "Leaf".into(),
            table: "Book".into()
        }))
        .is_err()
    );
    assert!(to_bytes(&Entry(true)).is_err());
    assert!(to_bytes(&Entry(42)).is_err());
    assert!(to_bytes(&Entry(vec!["x"])).is_err());
    assert!(to_bytes(&Entry(Entry("key"))).is_err());
    for key in ["*", "RTID(0)", "雪"] {
        let expected = Value::Object(vec![(key.into(), Value::Bool(true))]);
        let plain = to_bytes(&Entry(key)).unwrap();
        let direct = to_bytes(&Entry(DirectStr(key))).unwrap();
        assert!(matches!(direct[8], 0x81 | 0x82));
        for bytes in [plain, direct] {
            assert_eq!(from_bytes::<Value>(&bytes).unwrap(), expected);
            serde_rton::china::validate_frame(&bytes).unwrap();
        }
    }
}

#[test]
fn incomplete_blob_text_remains_editable() {
    use serde_rton::BinaryBlob;
    assert!(r#"$BINARY("0", 0)"#.parse::<BinaryBlob>().is_err());
    let text = r#""$BINARY(\"0\", 0)""#;
    let value: Value = serde_json::from_str(text).unwrap();
    assert!(matches!(value, Value::String(_)));
    let text = r#""$BINARY(\"FF\", 1)""#;
    let value: Value = serde_json::from_str(text).unwrap();
    assert_eq!(value, Value::Binary(BinaryBlob(vec![255])));
}

#[test]
fn indexed_conversion_matches_both_clients_for_all_varint_families() {
    for row in include_str!("vectors/varint-edges.tsv").lines().skip(1) {
        let (plain, expected) = row.split_once('\t').unwrap();
        let original = standard(&hex(plain));
        let expected = indexed(&hex(expected));
        assert_eq!(
            serde_rton::transcode_to_indexed(&original).unwrap(),
            expected,
            "{plain}"
        );
        assert_eq!(
            serde_rton::china::transcode_to_indexed(&original).unwrap(),
            expected,
            "{plain}"
        );
    }
}

#[test]
fn narrow_and_signed_integers_do_not_shift_raw_varint_hints() {
    // Mixed array checked against both clients. Only the two high-bit 0x24
    // fields and the high-bit 0x44 field switch from unsigned to signed.
    let source = standard(&hex(concat!(
        "86fd0b0a051207002724808080800848014509",
        "44ffffffffffffffffff0147240128808080800824ffffffff0ffe"
    )));
    let expected = object(Value::Array(vec![
        Value::UInt8(5),
        Value::UInt16(7),
        Value::UInt32(0),
        Value::Int32(i32::MIN),
        Value::UInt64(1),
        Value::Int64(-5),
        Value::Int64(-1),
        Value::UInt64(0),
        Value::Int32(1),
        Value::UInt32(1 << 31),
        Value::Int32(-1),
    ]));
    let actual = serde_rton::transcode_to_indexed(&source).unwrap();
    assert_eq!(actual, to_indexed_bytes(&expected).unwrap());
}

#[test]
fn unsigned_editor_values_keep_raw_signed_tags_only_on_original_frame_conversion() {
    // Include true unsigned fields, zero tags, nesting and duplicate bit patterns.
    let data = standard(&hex(concat!(
        "86fd07",
        "27",
        "4801",
        "28ffffffff0f",
        "86fd02",
        "24ffffffff0f",
        "47fe",
        "46ffffffffffffffff",
        "44ffffffffffffffffff01",
        "26ffffffff",
        "fe"
    )));
    let frame = serde_rton::Frame::from_bytes(&data).unwrap();
    let tree = from_bytes::<Value>(&data).unwrap();
    assert_eq!(frame.value(), &tree);
    let Value::Object(fields) = &tree else {
        unreachable!()
    };
    let Value::Array(values) = &fields[0].1 else {
        unreachable!()
    };
    assert_eq!(
        values[3],
        Value::Array(vec![Value::UInt32(u32::MAX), Value::UInt64(0)])
    );
    assert_eq!(values[5], Value::UInt64(u64::MAX));
    let indexed = frame.to_indexed().unwrap();
    let Value::Object(fields) = from_bytes::<Value>(&indexed).unwrap() else {
        unreachable!()
    };
    let Value::Array(values) = &fields[0].1 else {
        unreachable!()
    };
    assert_eq!(values[2], Value::UInt32(u32::MAX));
    assert_eq!(
        values[3],
        Value::Array(vec![Value::Int32(-1), Value::UInt64(0)])
    );
    assert_eq!(values[4], Value::UInt64(u64::MAX));
    assert_eq!(values[5], Value::Int64(-1));
    assert_eq!(values[6], Value::UInt32(u32::MAX));
    let edited = object(Value::Array(vec![Value::UInt64(u64::MAX); 7]));
    assert_eq!(
        frame
            .encode_edited(&edited, serde_rton::FileVersion::Indexed)
            .unwrap(),
        to_indexed_bytes(&edited).unwrap()
    );
}

#[test]
fn indexed_member_offsets_point_immediately_past_each_value() {
    for row in include_str!("vectors/value-end-offsets.tsv")
        .lines()
        .skip(1)
    {
        let mut fields = row.split('\t');
        let name = fields.next().unwrap();
        let plain = hex(fields.next().unwrap());
        let expected = hex(fields.next().unwrap());
        assert_eq!(
            serde_rton::transcode_to_indexed(&plain).unwrap(),
            expected,
            "{name}"
        );
        assert_eq!(
            from_bytes::<Value>(&expected).unwrap(),
            from_bytes::<Value>(&plain).unwrap()
        );
    }
}

#[test]
fn reports_reference_coordinates_and_payload_errors_precisely() {
    use serde_rton::Error;
    for tag in [0x91, 0x93] {
        assert!(matches!(
            from_bytes::<Value>(&standard(&[tag, 7])),
            Err(Error::UnknownStringIndex { index: 7 })
        ));
    }
    for tag in [0xb1, 0xb3] {
        assert!(matches!(
            from_bytes::<Value>(&indexed(&[tag, 0x34, 0x12, 0, 0])),
            Err(Error::UnknownStringOffset { offset: 0x1234 })
        ));
    }
    assert!(matches!(
        from_bytes::<Value>(&indexed(&[0xb2, 5, 0, 0, 0])),
        Err(Error::InvalidUtf32ByteLength { byte_len: 5 })
    ));
    assert!(matches!(
        from_bytes::<Value>(&standard(&[0x83, 0x7f])),
        Err(Error::UnknownRtidPayloadTag(0x7f))
    ));
    assert!(matches!(
        from_bytes::<Value>(&indexed(&[0xb9, 0xfd, 255, 255, 255, 255])),
        Err(Error::ArrayOffsetTableTooLarge)
    ));
}

#[test]
fn offset_table_limits_are_distinct_from_the_spare_slot_budget() {
    use serde_rton::{Error, transcode_to_indexed};
    // 2^30 slots already require more than 4 GiB when the last offset is included.
    let source = standard(&hex("86fd8080808004fe"));
    assert!(matches!(
        transcode_to_indexed(&source),
        Err(Error::ArrayOffsetTableTooLarge)
    ));
    let target = indexed(&hex("b9fd00000040"));
    assert!(matches!(
        from_bytes::<Value>(&target),
        Err(Error::ArrayOffsetTableTooLarge)
    ));
    // 2^32 slots cannot be stored in the capacity field itself.
    let source = standard(&hex("86fd8080808010fe"));
    assert!(matches!(
        transcode_to_indexed(&source),
        Err(Error::ArrayCapacityOutOfRange)
    ));
}

#[test]
fn indexed_offset_tables_can_span_multiple_read_batches() {
    let value = object(Value::Array(vec![Value::Bool(true); 2048]));
    let bytes = to_indexed_bytes(&value).unwrap();
    assert_eq!(from_bytes::<Value>(&bytes).unwrap(), value);
    assert_eq!(serde_rton::transcode_to_indexed(&bytes).unwrap(), bytes);
}
