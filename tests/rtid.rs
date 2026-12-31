use serde_rton::{Rtid, RuntimeHandle, Value, from_bytes, to_bytes, to_indexed_bytes};

#[test]
fn text_import_matches_both_ios_reference_writers() {
    for line in include_str!("vectors/rtid-import.tsv").lines().skip(1) {
        let (text, hex) = line.split_once('\t').unwrap();
        let id = Rtid::from_pvz2_str(text).unwrap();
        let tree = Value::Object(vec![("k".into(), Value::Rtid(id))]);
        let bytes = to_bytes(&tree).unwrap();
        let field = &bytes[11..bytes.len() - 5];
        assert_eq!(
            field
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
            hex,
            "{text}"
        );
        for frame in [bytes, to_indexed_bytes(&tree).unwrap()] {
            assert_eq!(from_bytes::<Value>(&frame).unwrap(), tree, "{text}");
        }
    }
}

#[test]
fn handles_are_table_relative_and_independent_of_the_stored_uid() {
    // Both clients format these live slots the same way, even with an explicit UID.
    for (slot, generation, table_id, uid, short) in [
        (34, 12, 4, "RTID(12.34.0000abcd@.)", "RTID(:34.12@4)"),
        (34, 13, 4, "RTID(13.34.0000abcd@.)", "RTID(:34.13@4)"),
        (34, 12, 4, "RTID(12.700.000004d2@.)", "RTID(:34.12@4)"),
        (
            65542,
            25,
            4,
            "RTID(25.65542.00000abc@.)",
            "RTID(:65542.25@4)",
        ),
        (34, 12, 8193, "RTID(12.34.ffffffff@.)", "RTID(:34.12@8193)"),
    ] {
        let handle = RuntimeHandle::new(slot, generation, Some(table_id)).unwrap();
        assert_eq!(handle.to_string(), short);
        assert_eq!(short.parse::<RuntimeHandle>().unwrap(), handle);
        let relative = handle.relative_to(table_id);
        assert_eq!(relative.to_string(), format!("RTID(:{slot}.{generation})"));
        assert_eq!(
            relative.to_string().parse::<RuntimeHandle>().unwrap(),
            relative
        );
        assert_eq!(relative.table_id(), None);
        assert_eq!(handle.relative_to(1), handle);
        assert_eq!(uid.parse::<Rtid>().unwrap().to_string(), uid);
        assert!(uid.parse::<RuntimeHandle>().is_err());
    }
}

#[test]
fn handle_widths_follow_the_two_slot_encodings() {
    for text in [
        "RTID(:65535.4294967295@16383)",
        "RTID(:16777215.16777215@0)",
        "RTID(:0.0)",
    ] {
        let value: RuntimeHandle = text.parse().unwrap();
        assert_eq!(value.to_string(), text);
    }
    for text in [
        "RTID(:65536.16777216)",
        "RTID(:16777216.1)",
        "RTID(:1.2@16384)",
        "RTID(:1.2@4294967296)",
        "RTID(:18446744073709551616.0)",
        "RTID(:1.2@)",
        "RTID(:1.2@.)",
        "RTID(:1.2@3@4)",
        "RTID(:1.2.3)",
        "RTID(:-1.2)",
        "RTID(:1.+2)",
        "RTID(:.2)",
        "RTID(Leaf@Book)",
        "RTID(0)",
    ] {
        assert!(text.parse::<RuntimeHandle>().is_err(), "{text}");
    }
}

#[test]
fn binary_references_keep_explicit_table_fields_and_aliases() {
    for id in [
        Rtid::Uid {
            generation: 12,
            slot: 34,
            stamp: 0xabcd,
            table_name: Some(".".into()),
        },
        Rtid::Uid {
            generation: 12,
            slot: 700,
            stamp: 1234,
            table_name: Some("Book".into()),
        },
        Rtid::Alias {
            alias: "1.2.3".into(),
            table: "Book".into(),
        },
        Rtid::Alias {
            alias: ":34.12".into(),
            table: "4".into(),
        },
    ] {
        let tree = Value::Object(vec![("k".into(), Value::Rtid(id))]);
        for bytes in [to_bytes(&tree).unwrap(), to_indexed_bytes(&tree).unwrap()] {
            assert_eq!(from_bytes::<Value>(&bytes).unwrap(), tree);
        }
    }
}

#[test]
fn editable_tokens_preserve_values_that_the_client_can_normalize() {
    for input in [
        "RTID(0.0.00000000@.)",
        "RTID(1Hero@Book)",
        "RTID(1a.2b.0000000c@Book)",
        "RTID(Leaf@)",
        "RTID(12.34.0000abcd@)",
    ] {
        let editable = input.parse::<Rtid>().unwrap();
        assert_ne!(editable, Rtid::from_pvz2_str(input).unwrap());
        assert_eq!(editable.to_string(), input);
        let json = serde_json::to_string(input).unwrap();
        assert_eq!(serde_json::from_str::<Rtid>(&json).unwrap(), editable);
        assert_eq!(
            serde_json::from_str::<Value>(&json).unwrap(),
            Value::Rtid(editable)
        );
    }

    let large = "RTID(4294967296.18446744073709551615.ffffffff@Book)";
    assert_eq!(Rtid::from_pvz2_str(large).unwrap().to_string(), large);
    let invalid = "RTID(:16777216.1)";
    assert!(invalid.parse::<Rtid>().is_err());
    assert_eq!(
        serde_json::from_value::<Value>(serde_json::json!(invalid)).unwrap(),
        Value::String(invalid.into())
    );
}
