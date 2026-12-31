# serde-rton

`serde-rton` is a Serde-based reader and writer for PopCap/PvZ2 RTON files.

Use `Value` for generic Serde interchange, or wrap a value in `Pvz2` to
read and write the client’s text conventions with your chosen Serde format.

## Features

- Deserialize RTON into ordinary Rust structs with `serde::Deserialize`.
- Serialize Rust values back to standard RTON with `serde::Serialize`.
- Use `serde_rton::Value` as a dynamic AST when the schema is unknown.
- Preserve object entry order and duplicate keys when using `Value`.
- Read standard RTON files and PvZ2 compact runtime RTON files.
- Write standard RTON with `to_bytes` / `to_writer`.
- Write compact runtime RTON with `to_compact_bytes` / `to_compact_writer`.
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

Use the `Pvz2` adapter for client JSON. The library has no runtime dependency
on `serde_json`. When reading precise decimals, enable `serde_json`'s
`float_roundtrip` feature.

```rust
use serde_rton::{Pvz2, Value, from_bytes, to_bytes};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let text = r#"{"id":"RTID(12.34.0000abcd@.)","value":1.5,"value":5}"#;
    let Pvz2(tree) = serde_json::from_str::<Pvz2<Value>>(text)?;
    let bytes = to_bytes(&tree)?;
    let decoded: Value = from_bytes(&bytes)?;
    assert_eq!(serde_json::to_string(&Pvz2(&decoded))?, text);
    Ok(())
}
```

- Raw IDs use `RTID(name@parent)` in text. Both binary encodings store the
  parent first. There is no automatic reversal of names from older exports.
- `FromStr`, `Display`, Serde and `Pvz2` use decimal ID and group numbers,
  eight hexadecimal digits for the object, and `@.` for unnamed UIDs.
  `RTID(12.34.0000abcd@.)` means ID 12 and group 34. `RTID(a.b.c@Book)`
  refers to the raw name `a.b.c`. No hexadecimal ID guessing is applied.
- The runtime protocol also accepts `RTID(:12.34)` and `RTID(:12.34@99)`.
  Use `to_runtime_string` for those short forms. The object after `@` is decimal.
- Integer literals use `i32` when representable. Larger values retain their
  range. A double is narrowed only if round-tripping through `f32` is exact.
  Explicit Rust types and binary input retain their widths.
- The adapter recognizes valid `$BINARY` strings. Keep the original binary
  tree when editing if unmodified fields need to retain their original types.

### Typed strings and binary blocks

A Rust string or object key such as `RTID(0)` now writes a literal string.
Use `Value::Rtid(Rtid::Null)` for an explicit reference. The PvZ2 text
adapter still recognizes RTID values. `Option<Rtid>` reads `84`, `83 00`
and `BA 00` as `None`.

The conventional `$BINARY("0102", 2)` form uses `Value::Binary`. For an
independent description or marker, handle `Value::BinaryField` in exhaustive
matches. For example, `$BINARY("0102", 2, 7, "696D67")` carries two raw bytes,
marker 7 and the Latin-1 description `img`. Both strings use hex. This extended
notation is for round trips through `Pvz2<Value>`. Compact stores the
description and bytes but omits the standard marker. An unknown Compact
description subtag uses `null` in the last position and can only be written
back to Compact.

## Generic JSON semantics

These rules apply to plain `Value` without the `Pvz2` adapter. JSON does
not record the original RTON tags.

- Integer width is not preserved. For example, `Value::Int32(1)` serializes as
  JSON number `1`; reading that JSON back into `Value` may produce
  `Value::UInt8(1)` or another smallest fitting numeric variant.
- VarInt tags are not preserved. `Value::VarIntI32(VarInt(1))` becomes a JSON
  number and is read back as a normal integer value.
- RTID values serialize as strings such as `"RTID(0)"` or
  `"RTID(name@parent)"`. Valid RTID strings are read back as `Value::Rtid`.
- Binary blobs serialize as strings like `"$BINARY(\"0A0B\", 2)"` in
  human-readable formats. Reading that JSON string back into `Value` produces a
  normal `Value::String`, not `Value::Binary`.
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
            Value::Rtid(Rtid::Raw {
                name: "Plant".to_string(),
                parent: "Images".to_string(),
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
    compact_i32: VarInt<i32>,

    // Emits a direct string tag (0x81/0x82) instead of an interned string
    // definition/reference pair (0x90-0x93).
    direct_name: DirectStr<String>,
}
```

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
standard UTF-8. Narrow strings always use Latin-1. Compact decoding removes
only the final terminator, retaining text after embedded zero characters.

## PvZ2 China compatibility

Use `china::validate_frame(bytes)` before delivering a standard file to the
China client or `china::transcode_to_compact(bytes)` to check and convert in
one call. This profile additionally requires matching wide string byte
lengths and exact array counts. It rejects RTID groups and IDs
above `u32::MAX` with their field paths. The checked converter writes an
unnamed all-zero UID as null and uses `.` for an empty raw parent.

For general editing, `from_bytes` and `transcode_to_compact` accept spare
array slots, follow wide character counts and retain 64-bit UID components.
`Frame::china_layout_issue` reports a layout problem without rejecting the
generic read. `china::diagnostic` reports
width issues and display risks such as embedded NULs. Deserialize text into
`china::Text` to identify runtime colon forms before they lose their spelling.

## Frame rules

Standard RTON starts with an implicit object immediately after the header.
Compact RTON requires `0xB8` there. An explicit `0x85` or `0xB8` at the root
of a standard frame is rejected. Nested objects retain their own start tags.

Use string keys at every level. Standard keys use `81`, `82` or `90`–`93`,
and Compact keys use `B0`–`B7`. The literal keys `"*"` and `"RTID(0)"`
are valid strings. Value tags `02`, `83`, `84` and `BA` cannot serve as keys.
`Error::InvalidKey` reports the tag and byte offset relative to the frame.

## Compact Runtime RTON

PvZ2 also has a compact runtime RTON form using tags such as `0xB0`-`0xBC`.
This crate can read compact files and can write semantic `Value` trees to the
compact runtime form. `FileVersion::from_header` reads the version word.

Compact arrays store a little-endian capacity and `capacity + 1` offsets.
The last used offset points just past `0xFE`. Unused offsets are zero.
Every array requires its own `0xFE`, even when empty or full. Compact files
written without these markers are rejected. Use `transcode_to_compact` on a
complete frame to preserve spare capacity, or `decode_and_compact` when
you need both the tree and bytes. A fresh `Value::Array` writes its element
count as capacity. Offsets are relative to the beginning of the frame.
To bound allocations from short inputs, transcoding permits unused offset
slots totaling up to 64 MiB or the input length, whichever is larger.
This allowance does not apply to slots for actual elements.

```rust
use serde_rton::{to_compact_bytes, Value};

fn main() -> serde_rton::Result<()> {
    let value = Value::Object(vec![("flag".to_string(), Value::Bool(true))]);
    let bytes = to_compact_bytes(&value)?;
    std::fs::write("runtime.rton", bytes)?;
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
| RTID | `Rtid` / `Value::Rtid` | Serialized SexyAppFramework `RtId`; human-readable JSON emits RTID strings |
| Array | `Vec<T>` / `Value::Array` | Both encodings can end before the declared capacity |
| Object | structs/maps / `Value::Object` | `Value` preserves order and duplicate keys |

## Project Layout

- `src/lib.rs`: crate entry point and public re-exports.
- `src/de.rs` and `src/de/` handle deserialization, arrays and typed RTIDs.
- `src/ser.rs` and `src/ser/` write standard and compact frames and check map keys.
- `src/frame.rs` handles version detection and root validation.
- `src/pvz2.rs` defines the opt-in text adapter.
- `src/value.rs`: dynamic `Value` AST and Serde implementation.
- `src/rtid.rs`: SexyAppFramework `RtId` value parsing and serialization.
- `src/tags.rs`: file markers and tag identifiers.
- `src/binary.rs`: `BinaryBlob` support.
- `src/varint.rs`: `VarInt` and `DirectStr` wrappers.
- `src/crypto.rs`: encrypted RTON helpers.
- `samples/rton/`: curated real-world RTON fixtures.

## Testing

`tests/china.rs` uses synthetic inputs and expected standard-to-Compact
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
- `RTON -> Value -> compact RTON -> Value`
- `RTON -> Value -> serde_json -> Value -> RTON`

`tests/pvz2_vectors.rs` checks synthetic fields against recorded iOS client
outputs and tests offsets, formatted IDs, integer widths, and decimal input.
The tests use no game installation or external service.

## License

AGPL-3.0-or-later. See [LICENSE](LICENSE).
