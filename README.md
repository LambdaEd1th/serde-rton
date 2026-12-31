# serde-rton

`serde-rton` is a Serde-based reader and writer for PopCap/PvZ2 RTON files.

Use `Value` directly for RTON and text. It applies the PvZ2 client’s number
selection and recognizes RTID and binary block values when importing text.

## Features

- Deserialize RTON into ordinary Rust structs with `serde::Deserialize`.
- Serialize Rust values back to standard RTON with `serde::Serialize`.
- Use `serde_rton::Value` as a dynamic AST when the schema is unknown.
- Preserve object entry order and duplicate keys when using `Value`.
- Read both Standard RTON and Indexed RTON.
- Write standard RTON with `to_bytes` / `to_writer`.
- Write Indexed RTON with `to_indexed_bytes` or `to_indexed_writer`.
- Support RTID values, BinaryBlob values, string interning, direct strings, and
  explicit VarInt wrappers.
- Provide optional Rijndael-192-CBC helpers for encrypted PvZ2 RTON payloads
  behind the `crypto` feature.

## Installation

```toml
[dependencies]
serde = { version = "1.0", features = ["derive"] }
serde_json = "1.0" # only needed if you want JSON output/input
serde-rton = { git = "https://github.com/LambdaEd1th/serde-rton" }
```

For local development inside this repository:

```toml
serde-rton = { path = "." }
```

Enable encrypted-RTON helpers with:

```toml
serde-rton = { path = ".", default-features = false, features = ["crypto"] }
```

## RTON to JSON with serde_json

Use `serde_rton::Value` if you want a generic RTON tree, then pass it directly
to `serde_json`.

```rust
use serde_rton::{from_bytes, Value};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let rton = std::fs::read("config.rton")?;
    let value: Value = from_bytes(&rton)?;

    let json = serde_json::to_string_pretty(&value)?;
    std::fs::write("config.json", json)?;

    Ok(())
}
```

`Value::Object` stores entries as `Vec<(String, Value)>`, so duplicate object
keys and entry order are preserved when serializing through `serde_json`.
Avoid converting through `serde_json::Value` or a `HashMap` if duplicate keys or
ordering matter.

## JSON to RTON with serde_json

Deserialize JSON directly into `serde_rton::Value`, then write RTON.

```rust
use serde_rton::{to_bytes, Value};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let json = std::fs::read("config.json")?;
    let value: Value = serde_json::from_slice(&json)?;

    let rton = to_bytes(&value)?;
    std::fs::write("config.rton", rton)?;

    Ok(())
}
```

For known schemas, deserialize JSON into your own struct and serialize that
struct to RTON:

```rust
use serde::{Deserialize, Serialize};
use serde_rton::to_bytes;

#[derive(Debug, Deserialize, Serialize)]
struct LevelConfig {
    objclass: String,
    flags: Vec<String>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let json = std::fs::read("level.json")?;
    let config: LevelConfig = serde_json::from_slice(&json)?;

    let rton = to_bytes(&config)?;
    std::fs::write("level.rton", rton)?;

    Ok(())
}
```

## PvZ2 text conventions

Deserialize text directly into `Value`. The library has no runtime dependency
on `serde_json`. For precise decimal input, enable its `float_roundtrip` feature.

```rust
use serde_rton::{Value, from_bytes, to_bytes};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let text = r#"{"id":"RTID(12.34.0000abcd@.)","value":1.5,"value":5}"#;
    let tree: Value = serde_json::from_str(text)?;
    let bytes = to_bytes(&tree)?;
    let decoded: Value = from_bytes(&bytes)?;
    assert_eq!(serde_json::to_string(&decoded)?, text);
    Ok(())
}
```

- JSON, YAML and TOML integers use `Int32` whenever possible. Larger positive
  integers use `UInt32` through `4294967295` and `UInt64` above that.
  Negative values below `i32::MIN` use `Int64`.
- A finite double becomes a `Float` only if conversion to `f32` and back is exact.
  For example, `1.5` becomes a `Float` and `0.1` stays a `Double`.
- Keep the original binary tree if unmodified fields must retain exact types.

### RtDb object references

- `Rtid::Alias { alias, table }` displays as `RTID(Leaf@Book)`. Both encodings
  store the table first, then the alias. A dot selects the current table.
- `Rtid::Uid { generation, slot, stamp, table_name }` displays as
  `RTID(12.34.0000abcd@.)`. The two decimal numbers appear in reverse order
  on the wire, followed by the little-endian stamp. Subtag `01` omits the
  table field. Subtag `02` includes it, even for an explicit `.`.
- `RuntimeHandle` describes a live slot, generation and optional numeric
  table ID. A stored UID may have been supplied externally. Resolving a live
  handle requires the current RtDb table and its records.

```rust
use serde_rton::{Rtid, RuntimeHandle};

fn main() -> serde_rton::Result<()> {
    let text = "RTID(:34.12@4)";
    let handle: RuntimeHandle = text.parse()?;
    assert_eq!(handle.relative_to(4).to_string(), "RTID(:34.12)");
    assert_eq!(Rtid::from_pvz2_str("RTID(:34.12)")?, Rtid::Null);
    assert_eq!(Rtid::from_pvz2_str(text)?, Rtid::Alias {
        alias: ":34.12".into(), table: "4".into()
    });
    Ok(())
}
```

Use `Rtid::from_pvz2_str` to follow the client's token import rules. For
example, `RTID(1Hero@Book)`, `RTID(Leaf@)` and `RTID(0.0.00000000@.)`
import as null. The editable `FromStr` and Serde paths retain these values.
Keep the binary source to distinguish a numeric-looking alias from a UID
and an explicit `.` table field from an omitted one. Both parsers retain
wide decimal fields for validation before writing to a 32-bit target.

### Typed strings and binary blocks

When importing text into `Value`, valid RTID and `$BINARY` strings become
typed values. Malformed strings and all object keys stay literal. To write
literal text that looks like a reference or a block, construct `Value::String`
or use a typed Rust `String`. A binary string tag always reads as a string.

Use `Value::Rtid(Rtid::Null)` for an explicit null reference.
`Option<Rtid>` reads `84`, `83 00` and `BA 00` as `None`.

The conventional `$BINARY("0102", 2)` form uses `Value::Binary`. For an
independent description or marker, handle `Value::BinaryField` in exhaustive
matches. For example, `$BINARY("0102", 2, 7, "696D67")` carries two raw bytes,
marker 7 and the Latin-1 description `img`. Both strings use hex. This extended
notation round-trips through `Value`. Indexed RTON stores the
description and bytes but omits the standard marker. An unknown Indexed
description subtag uses `null` in the last position and can only be written
back to Indexed RTON. Use `standard_marker()` for described fields and
`opaque_indexed_tag()` for opaque fields. Only the applicable accessor
returns `Some`.

## JSON round trips

JSON omits several RTON tag details.

- Integer widths and VarInt tags can change. For example, `Value::UInt8(1)`
  and `Value::VarIntI32(VarInt(1))` both emit `1` and read back as `Value::Int32(1)`.
- Literal strings that match RTID or binary block syntax share the same
  JSON representation as their typed equivalents.
- `Value::Null` serializes as JSON `null`. Both `null` and `"RTID(0)"`
  deserialize to `Value::Rtid(Rtid::Null)`.
- `serde_json` does not accept `NaN`, `Infinity`, or `-Infinity` as input.
  Serializing non-finite Rust floats with `serde_json` produces JSON `null`,
  which is not a reversible `Value` representation.
- Large `u64` values serialize as JSON numbers. Some JSON consumers, especially
  JavaScript, may lose precision above `2^53 - 1`.

Keep the original bytes if an unchanged file must be identical. The binary
`Value` path retains integer widths and RTID subtypes, but writers select
canonical tags, string references and array capacities.

## Dynamic Value Editing

Use `Value` when you need to edit unknown files without defining Rust structs.

```rust
use serde_rton::{from_bytes, to_bytes, Rtid, Value};

fn main() -> serde_rton::Result<()> {
    let data = std::fs::read("config.rton")?;
    let mut value: Value = from_bytes(&data)?;

    if let Value::Object(entries) = &mut value {
        entries.push(("enabled".to_string(), Value::Bool(true)));
        entries.push(("score".to_string(), Value::Int16(1024)));
        entries.push((
            "resource".to_string(),
            Value::Rtid(Rtid::Alias {
                alias: "Plant".to_string(),
                table: "Images".to_string(),
            }),
        ));
    }

    std::fs::write("config_edited.rton", to_bytes(&value)?)?;
    Ok(())
}
```

## Strongly Typed RTON

For stable schemas, normal Serde structs are more ergonomic than `Value`.

```rust
use serde::{Deserialize, Serialize};
use serde_rton::{from_bytes, to_bytes};

#[derive(Debug, Deserialize, Serialize)]
struct LevelData {
    version: u32,
    #[serde(rename = "objclass")]
    class_name: String,
    props: LevelProps,
}

#[derive(Debug, Deserialize, Serialize)]
struct LevelProps {
    zombies: Vec<String>,
    waves: i32,
}

fn main() -> serde_rton::Result<()> {
    let data = std::fs::read("level.rton")?;
    let mut level: LevelData = from_bytes(&data)?;

    level.props.waves += 1;

    std::fs::write("level_edited.rton", to_bytes(&level)?)?;
    Ok(())
}
```

## Controlling RTON Encoding

Most users can rely on the default serializer. When you need specific RTON
encoding behavior, use the wrapper types.

```rust
use serde::Serialize;
use serde_rton::{DirectStr, VarInt};

#[derive(Serialize)]
struct EncodedFields {
    // Forces signed varint tag selection instead of the adaptive default.
    varint_i32: VarInt<i32>,

    // Emits a direct string tag (0x81/0x82) instead of an interned string
    // definition/reference pair (0x90-0x93).
    direct_name: DirectStr<String>,
}
```

The adaptive signed writers can choose a raw VarInt (`24` or `44`).
Signed `VarInt<T>` wrappers force ZigZag (`25` or `45`). Unsigned wrappers
use `28` or `48`. A raw payload with its high bit set reads as an unsigned
`Value` to retain the full magnitude. `Frame::to_indexed` keeps the original
signed tag and bits for client conversion. Edited values use their own types.

## Editing existing frames

Use `Frame::from_bytes` to retain source encoding information. The source
tree is immutable. Write the edited copy with `encode_edited` to reuse direct
strings and separate narrow and wide tables at unchanged positions. New fields
use normal encoding and arrays use their current lengths. Changes to key order
or array length invalidate positional hints inside the affected container.

```rust
use serde_rton::{FileVersion, Frame, Value};

fn set_flag(input: &[u8]) -> serde_rton::Result<Vec<u8>> {
    let frame = Frame::from_bytes(input)?;
    let mut edited = frame.value().clone();
    if let Value::Object(entries) = &mut edited {
        for (key, value) in entries {
            if key == "enabled" {
                *value = Value::Bool(true);
            }
        }
    }
    frame.encode_edited(&edited, FileVersion::Standard)
}
```

Wide strings (`82` and `92`) accept paired CESU-8 surrogates. Writers emit
standard UTF-8. Narrow strings always use Latin-1. Indexed decoding removes
only the final terminator, retaining text after embedded zero characters.

## PvZ2 China compatibility

Use `china::validate_frame(bytes)` before delivering a standard file to the
China client or `china::transcode_to_indexed(bytes)` to check and convert in
one call. This profile additionally requires matching wide string byte
lengths and exact array counts. It rejects UID slots and generations
above `u32::MAX` with their field paths. The checked converter writes an
all-zero UID without a table field as null and uses `.` for an empty alias table.

For general editing, `from_bytes` and `transcode_to_indexed` accept spare
array slots, count encoded units in wide strings and retain 64-bit UID components.
`Frame::china_layout_issue` reports a layout problem without rejecting the
generic read. `china::diagnostic` reports
width issues and display risks such as embedded NULs. Deserialize text into
`china::Text` and check `has_runtime_handle_syntax` to detect short handles
even when a token becomes an alias or a null reference.

## Frame rules

Standard RTON starts with an implicit object immediately after the header.
Indexed RTON requires `0xB8` there. An explicit `0x85` or `0xB8` at the root
of a standard frame is rejected. Nested objects retain their own start tags.

`FileVersion::root_members_offset` returns the offset of the first key or
the root terminator. Standard starts at byte 8 and Indexed at byte 9.

Use string keys at every level. Standard keys use `81`, `82` or `90`–`93`,
plus `02` for the literal key `"*"`. The shorthand consumes no string table
slot. `Frame::encode_edited` retains it for unchanged keys when writing
Standard. Indexed uses `B0`–`B7`, including for `"*"`. A string key such as
`"RTID(0)"` stays literal. RTID tags `83`, `84` and `BA` cannot serve as keys.
`Error::InvalidKey` reports the tag and byte offset relative to the frame.

## Indexed RTON

PvZ2 converts Standard RTON (`0x00000001`) to Indexed RTON (`0x00010001`)
when loading resources. `FileVersion::from_header` distinguishes the two
encodings. The indexed layout uses tags `0xB0`–`0xBC` and adds offsets so the
reader can skip a field or locate an array element directly. These offsets
usually increase the file size.

Indexed references point to string data by frame-relative byte offset.
Standard references use a zero-based table index. Indexed key tags `B4`–`B7`
also carry the offset immediately after the associated value, where the next
key or the object terminator begins.

Indexed arrays store a little-endian capacity and `capacity + 1` offsets.
The last used offset points just past `0xFE`. Unused offsets are zero.
Every array requires its own `0xFE`, even when empty or full. Indexed files
written without these markers are rejected. Use `transcode_to_indexed` on a
complete frame to preserve spare capacity, or `decode_and_index` when
you need both the tree and bytes. A fresh `Value::Array` writes its element
count as capacity. Offsets are relative to the beginning of the frame.
To bound allocations from short inputs, transcoding permits unused offset
slots totaling up to 64 MiB or the input length, whichever is larger.
This allowance does not apply to slots for actual elements.

```rust
use serde_rton::{to_indexed_bytes, Value};

fn main() -> serde_rton::Result<()> {
    let value = Value::Object(vec![("flag".to_string(), Value::Bool(true))]);
    let bytes = to_indexed_bytes(&value)?;
    std::fs::write("indexed.rton", bytes)?;
    Ok(())
}
```

## Encrypted RTON Payloads

PvZ2 encrypted RTON payloads use a `[0x10, 0x00]` prefix and
Rijndael-192-CBC. The crypto helpers operate on bytes; after decrypting, pass
the plaintext to `from_bytes`.

```rust
use serde_rton::crypto::{decrypt_data, encrypt_data};
use serde_rton::{from_bytes, to_bytes, Value};

fn main() -> serde_rton::Result<()> {
    let encrypted = std::fs::read("encrypted.rton")?;
    let plain = decrypt_data(&encrypted)?;

    let value: Value = from_bytes(&plain)?;
    let edited = to_bytes(&value)?;
    let encrypted_edited = encrypt_data(&edited)?;

    std::fs::write("encrypted_edited.rton", encrypted_edited)?;
    Ok(())
}
```

## RTON Mapping

| RTON concept | Rust representation | Notes |
| --- | --- | --- |
| Booleans | `bool` / `Value::Bool` | Uses dedicated true/false tags |
| Fixed integers | `i8`, `u8`, `i16`, `u16`, `i32`, `u32`, `i64`, `u64` | Zero tags are used when appropriate |
| VarInts | `VarInt<T>` / `Value::VarInt*` | Exact VarInt tags are not preserved through JSON |
| Floats | `f32`, `f64` / `Value::Float`, `Value::Double` | Non-finite values are not JSON reversible |
| Strings | `String` / `Value::String` | Standard writer interns strings by default |
| Direct strings | `DirectStr<T>` | Forces direct string tags |
| Binary block | `Value::Binary`, `Value::BinaryField` | `$BINARY(...)` retains independent payload and description bytes |
| RTID | `Rtid` / `Value::Rtid` | RtDb object references use `RTID(...)` strings in JSON |
| Array | `Vec<T>` / `Value::Array` | Both encodings can end before the declared capacity |
| Object | structs/maps / `Value::Object` | `Value` preserves order and duplicate keys |

## Project Layout

- `src/lib.rs`: crate entry point and public re-exports.
- `src/de.rs` and `src/de/` handle deserialization, arrays and typed RTIDs.
- `src/ser.rs` and `src/ser/` write standard and indexed frames and check map keys.
- `src/frame.rs` handles version detection and root validation.
- `src/value.rs` defines the dynamic tree, Serde implementation and client text rules.
- `src/rtid.rs` and `src/rtid/handle.rs` separate file references and live handles.
- `src/tags.rs` defines the file markers, value tags and RTID subtags.
- `src/binary.rs` handles `BinaryBlob` and `BinaryField`.
- `src/varint.rs`: `VarInt` and `DirectStr` wrappers.
- `src/crypto.rs`: encrypted RTON helpers.
- `samples/rton/`: curated real-world RTON fixtures.

## Testing

`tests/rtid.rs` and `tests/pvz2_vectors.rs` check synthetic object references,
integer boundaries and key offsets against both iOS clients (international
13.6.3 and China 4.3.42.3). `tests/china.rs` uses synthetic inputs and expected Standard-to-Indexed
results from the China iOS 4.3.42.3 converter. Run `cargo test --test china`
to verify the regional rules alongside the shared frame checks.

```bash
cargo fmt
cargo test
cargo clippy --all-targets --all-features -- -D warnings
```

The curated fixtures under `samples/rton/` are included in `cargo test` and are
checked with:

- `RTON -> Value`
- `RTON -> Value -> standard RTON -> Value`
- `RTON -> Value -> indexed RTON -> Value`
- `RTON -> Value -> serde_json -> Value -> RTON`

`tests/pvz2_vectors.rs` checks synthetic fields against recorded iOS client
outputs and tests offsets, formatted IDs, integer widths, and decimal input.
The tests use no game installation or external service.

## License

AGPL-3.0-or-later. See [LICENSE](LICENSE).
