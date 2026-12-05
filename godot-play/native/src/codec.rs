//! The small part of Godot's debugger wire used by the macOS embedded game.
//!
//! Pinned to Godot 4.7-stable, 5b4e0cb0fd279832bbdd69fed5354d4e5ad26f88:
//! `core/io/marshalls.cpp`, `core/debugger/remote_debugger.cpp`,
//! `core/input/input_event_codec.cpp`, and `platform/macos/embedded_debugger.mm`.
//! No object deserialization or general debugger SDK. Unsupported Variants are errors.

use std::io::{self, Read, Write};

pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
const MAX_DEPTH: usize = 64;
const MAX_VALUES: usize = 65_536;
const FLAG_64: u32 = 1 << 16;

#[derive(Clone, Debug, PartialEq)]
pub enum Variant {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Vector2(f64, f64),
    Vector2i(i32, i32),
    Bytes(Vec<u8>),
    Array(Vec<Variant>),
    Dictionary(Vec<(Variant, Variant)>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub name: String,
    pub thread_id: i64,
    pub args: Vec<Variant>,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Reads the entire bounded packet before decoding. An unsupported Variant returns
/// `Unsupported` with the stream positioned at the next packet. A bad length or I/O
/// error is terminal: close the stream instead of attempting to resynchronize it.
/// Set a socket read deadline outside this function; it does not own the transport.
pub fn read_message(reader: &mut impl Read) -> io::Result<Message> {
    let mut header = [0; 4];
    reader.read_exact(&mut header)?;
    let length = u32::from_le_bytes(header) as usize;
    if !(4..=MAX_FRAME_BYTES).contains(&length) {
        return Err(invalid("Godot packet length is outside the allowed range"));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    decode_message(&body)
}

/// Decodes a packet body (without its four-byte length), useful for async readers.
pub fn decode_message(body: &[u8]) -> io::Result<Message> {
    let Variant::Array(mut values) = decode_variant(body)? else {
        return Err(invalid("Godot debugger message must be an Array"));
    };
    if values.len() != 3 {
        return Err(invalid("Godot debugger message must contain three fields"));
    }
    let args = match values.pop() {
        Some(Variant::Array(args)) => args,
        _ => return Err(invalid("Godot debugger arguments must be an Array")),
    };
    let thread_id = match values.pop() {
        Some(Variant::Int(id)) => id,
        _ => return Err(invalid("Godot debugger thread must be an integer")),
    };
    let name = match values.pop() {
        Some(Variant::String(name)) => name,
        _ => return Err(invalid("Godot debugger name must be a String")),
    };
    Ok(Message {
        name,
        thread_id,
        args,
    })
}

pub fn write_message(
    writer: &mut impl Write,
    name: &str,
    args: &[Variant],
    thread_id: i64,
) -> io::Result<()> {
    writer.write_all(&encode_message(name, args, thread_id)?)
}

/// Returns one complete length-prefixed packet. Never derives a thread ID from a
/// PID: reply on the ID from `game_view:set_context_id`, which runs on the main thread.
pub fn encode_message(name: &str, args: &[Variant], thread_id: i64) -> io::Result<Vec<u8>> {
    if name.len() > MAX_FRAME_BYTES {
        return Err(invalid("Godot message name exceeds the packet limit"));
    }
    let mut encoder = Encoder {
        bytes: vec![0; 4],
        values: 2,
        limit: MAX_FRAME_BYTES + 4,
    };
    encoder.word(28)?;
    encoder.word(3)?;
    encoder.value(&Variant::String(name.to_owned()), 1)?;
    encoder.value(&Variant::Int(thread_id), 1)?;
    encoder.array(args, 1)?;
    let length = (encoder.bytes.len() - 4) as u32;
    encoder.bytes[..4].copy_from_slice(&length.to_le_bytes());
    Ok(encoder.bytes)
}

pub fn context_id(message: &Message) -> io::Result<Option<u32>> {
    if message.name != "game_view:set_context_id" {
        return Ok(None);
    }
    match message.args.as_slice() {
        [Variant::Int(id)] if *id > 0 && *id <= u32::MAX as i64 => Ok(Some(*id as u32)),
        _ => Err(invalid("Godot context ID must be one nonzero uint32")),
    }
}

pub fn decode_variant(bytes: &[u8]) -> io::Result<Variant> {
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(invalid("Godot Variant exceeds the packet limit"));
    }
    let mut decoder = Decoder {
        bytes,
        offset: 0,
        values: 0,
    };
    let value = decoder.value(0)?;
    if decoder.offset != bytes.len() {
        return Err(invalid("Trailing data after Godot Variant"));
    }
    Ok(value)
}

pub fn encode_variant(value: &Variant) -> io::Result<Vec<u8>> {
    let mut encoder = Encoder {
        bytes: Vec::new(),
        values: 0,
        limit: MAX_FRAME_BYTES,
    };
    encoder.value(value, 0)?;
    Ok(encoder.bytes)
}

struct Decoder<'a> {
    bytes: &'a [u8],
    offset: usize,
    values: usize,
}

impl<'a> Decoder<'a> {
    fn take(&mut self, count: usize) -> io::Result<&'a [u8]> {
        let end = self
            .offset
            .checked_add(count)
            .ok_or_else(|| invalid("Godot length overflow"))?;
        let slice = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(|| invalid("Truncated Godot Variant"))?;
        self.offset = end;
        Ok(slice)
    }

    fn word(&mut self) -> io::Result<u32> {
        let mut bytes = [0; 4];
        bytes.copy_from_slice(self.take(4)?);
        Ok(u32::from_le_bytes(bytes))
    }

    fn long(&mut self) -> io::Result<u64> {
        let mut bytes = [0; 8];
        bytes.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(bytes))
    }

    fn real(&mut self, wide: bool) -> io::Result<f64> {
        if wide {
            Ok(f64::from_bits(self.long()?))
        } else {
            Ok(f32::from_bits(self.word()?) as f64)
        }
    }

    fn padded_bytes(&mut self) -> io::Result<&'a [u8]> {
        let count = self.word()? as usize;
        let value = self.take(count)?;
        self.take((4 - count % 4) % 4)?;
        Ok(value)
    }

    fn value(&mut self, depth: usize) -> io::Result<Variant> {
        self.values += 1;
        if depth > MAX_DEPTH || self.values > MAX_VALUES {
            return Err(invalid(
                "Godot Variant nesting or value count exceeds the limit",
            ));
        }
        let header = self.word()?;
        let kind = header & 0xff;
        let allowed_flags = if matches!(kind, 2 | 3 | 5) {
            FLAG_64
        } else {
            0
        };
        if header & !(0xff | allowed_flags) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Unsupported Godot Variant flags or typed container",
            ));
        }
        let wide = header & FLAG_64 != 0;
        Ok(match kind {
            0 => Variant::Nil,
            1 => Variant::Bool(self.word()? != 0),
            2 => Variant::Int(if wide {
                self.long()? as i64
            } else {
                self.word()? as i32 as i64
            }),
            3 => Variant::Float(self.real(wide)?),
            4 | 21 => Variant::String(
                std::str::from_utf8(self.padded_bytes()?)
                    .map_err(|_| invalid("Godot String is not UTF-8"))?
                    .to_owned(),
            ),
            5 => Variant::Vector2(self.real(wide)?, self.real(wide)?),
            6 => Variant::Vector2i(self.word()? as i32, self.word()? as i32),
            27 | 28 => {
                let count = (self.word()? & 0x7fff_ffff) as usize;
                let fields = if kind == 27 { 2 } else { 1 };
                if count > (MAX_VALUES - self.values) / fields
                    || count > (self.bytes.len() - self.offset) / (4 * fields)
                {
                    return Err(invalid(
                        "Godot container count exceeds remaining data or value budget",
                    ));
                }
                if kind == 27 {
                    let mut values = Vec::with_capacity(count);
                    for _ in 0..count {
                        values.push((self.value(depth + 1)?, self.value(depth + 1)?));
                    }
                    Variant::Dictionary(values)
                } else {
                    let mut values = Vec::with_capacity(count);
                    for _ in 0..count {
                        values.push(self.value(depth + 1)?);
                    }
                    Variant::Array(values)
                }
            }
            29 => Variant::Bytes(self.padded_bytes()?.to_vec()),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("Unsupported Godot Variant type {kind}"),
                ))
            }
        })
    }
}

struct Encoder {
    bytes: Vec<u8>,
    values: usize,
    limit: usize,
}

impl Encoder {
    fn push(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(invalid("Godot encoded packet exceeds the limit"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    fn word(&mut self, word: u32) -> io::Result<()> {
        self.push(&word.to_le_bytes())
    }

    fn padded_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        let count = u32::try_from(bytes.len()).map_err(|_| invalid("Godot byte count overflow"))?;
        self.word(count)?;
        self.push(bytes)?;
        self.push(&[0; 3][..(4 - bytes.len() % 4) % 4])
    }

    fn array(&mut self, values: &[Variant], depth: usize) -> io::Result<()> {
        if values.len() > MAX_VALUES {
            return Err(invalid("Godot Array exceeds value budget"));
        }
        self.word(28)?;
        self.word(values.len() as u32)?;
        for value in values {
            self.value(value, depth + 1)?;
        }
        Ok(())
    }

    fn value(&mut self, value: &Variant, depth: usize) -> io::Result<()> {
        self.values += 1;
        if depth > MAX_DEPTH || self.values > MAX_VALUES {
            return Err(invalid(
                "Godot Variant nesting or value count exceeds the limit",
            ));
        }
        match value {
            Variant::Nil => self.word(0),
            Variant::Bool(v) => {
                self.word(1)?;
                self.word(u32::from(*v))
            }
            Variant::Int(v) => {
                if let Ok(small) = i32::try_from(*v) {
                    self.word(2)?;
                    self.word(small as u32)
                } else {
                    self.word(2 | FLAG_64)?;
                    self.push(&v.to_le_bytes())
                }
            }
            Variant::Float(v) => {
                if (*v as f32) as f64 == *v {
                    self.word(3)?;
                    self.push(&(*v as f32).to_le_bytes())
                } else {
                    self.word(3 | FLAG_64)?;
                    self.push(&v.to_le_bytes())
                }
            }
            Variant::String(v) => {
                self.word(4)?;
                self.padded_bytes(v.as_bytes())
            }
            Variant::Vector2(x, y) => {
                // Both widths are accepted by Godot regardless of its real_t build setting.
                // Preserve double values instead of silently narrowing values we just decoded.
                if (*x as f32) as f64 == *x && (*y as f32) as f64 == *y {
                    self.word(5)?;
                    self.push(&(*x as f32).to_le_bytes())?;
                    self.push(&(*y as f32).to_le_bytes())
                } else {
                    self.word(5 | FLAG_64)?;
                    self.push(&x.to_le_bytes())?;
                    self.push(&y.to_le_bytes())
                }
            }
            Variant::Vector2i(x, y) => {
                self.word(6)?;
                self.word(*x as u32)?;
                self.word(*y as u32)
            }
            Variant::Bytes(v) => {
                self.word(29)?;
                self.padded_bytes(v)
            }
            Variant::Array(v) => self.array(v, depth),
            Variant::Dictionary(v) => {
                if v.len() > MAX_VALUES / 2 {
                    return Err(invalid("Godot Dictionary exceeds value budget"));
                }
                self.word(27)?;
                self.word(v.len() as u32)?;
                for (key, value) in v {
                    self.value(key, depth + 1)?;
                    self.value(value, depth + 1)?;
                }
                Ok(())
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub meta: bool,
}

impl Modifiers {
    fn bits(self) -> u8 {
        u8::from(self.shift)
            | (u8::from(self.control) << 1)
            | (u8::from(self.alt) << 2)
            | (u8::from(self.meta) << 3)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct KeyEvent {
    pub modifiers: Modifiers,
    pub pressed: bool,
    pub echo: bool,
    /// Godot Key values, not Cocoa hardware key codes or browser keyCode values.
    pub keycode: u32,
    pub physical_keycode: u32,
    pub key_label: u32,
    pub unicode: u32,
    /// Godot KeyLocation: unspecified = 0, left = 1, right = 2.
    pub location: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MouseButtonEvent {
    pub modifiers: Modifiers,
    pub pressed: bool,
    pub double_click: bool,
    /// Godot MouseButton: left = 1, right = 2, middle = 3, wheel = 4..7, extra = 8..9.
    pub button: u8,
    /// Local view coordinates in Cocoa points, top-left origin. Godot applies screen scale.
    pub position: [f32; 2],
    pub button_mask: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MouseMotionEvent {
    pub modifiers: Modifiers,
    pub position: [f32; 2],
    pub relative: [f32; 2],
    pub button_mask: u8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InputEvent {
    Key(KeyEvent),
    MouseButton(MouseButtonEvent),
    MouseMotion(MouseMotionEvent),
}

fn append_position(bytes: &mut Vec<u8>, position: [f32; 2]) -> io::Result<()> {
    for value in position {
        if !value.is_finite() {
            return Err(invalid("Godot input coordinates must be finite"));
        }
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    Ok(())
}

/// The private InputEvent byte codec, which is distinct from Variant encoding.
/// Build these bytes from typed inputs; never forward iframe-provided packed bytes:
/// Godot 4.7's decoder reads fixed offsets without validating the incoming length.
pub fn encode_input_event(event: &InputEvent) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(31);
    match event {
        InputEvent::Key(event) => {
            if event.location > 2 || char::from_u32(event.unicode).is_none() {
                return Err(invalid("Godot key location or Unicode scalar is invalid"));
            }
            bytes.push(0);
            bytes.push(
                event.modifiers.bits()
                    | (u8::from(event.echo) << 4)
                    | (u8::from(event.pressed) << 5),
            );
            for value in [
                event.keycode,
                event.physical_keycode,
                event.key_label,
                event.unicode,
            ] {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            bytes.push(event.location);
        }
        InputEvent::MouseButton(event) => {
            if !(1..=9).contains(&event.button) {
                return Err(invalid("Godot mouse button is invalid"));
            }
            bytes.push(1);
            bytes.push(
                event.modifiers.bits()
                    | (u8::from(event.pressed) << 5)
                    | (u8::from(event.double_click) << 6),
            );
            bytes.push(event.button);
            append_position(&mut bytes, event.position)?;
            bytes.push(event.button_mask);
        }
        InputEvent::MouseMotion(event) => {
            bytes.push(2);
            bytes.push(event.modifiers.bits());
            append_position(&mut bytes, event.position)?;
            bytes.extend_from_slice(&0_f32.to_le_bytes()); // Pressure: ordinary mouse, no pen.
            append_position(&mut bytes, [0.0, 0.0])?; // Tilt.
            append_position(&mut bytes, event.relative)?;
            bytes.push(event.button_mask);
        }
    }
    Ok(bytes)
}

/// Validate packed keyboard/mouse bytes received through the native-to-page-to-daemon
/// bridge before Godot's unchecked decoder sees them. No arbitrary event types.
pub fn validate_input_event(bytes: &[u8]) -> io::Result<()> {
    let Some(&kind) = bytes.first() else {
        return Err(invalid("Empty Godot input event"));
    };
    let (length, allowed_flags) = match kind {
        0 => (19, 0x3f),
        1 => (12, 0x6f),
        2 => (31, 0x0f),
        _ => return Err(invalid("Unsupported Godot input event")),
    };
    if bytes.len() != length || bytes[1] & !allowed_flags != 0 {
        return Err(invalid("Invalid Godot input length or flags"));
    }
    if kind == 0 {
        let unicode = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
        if bytes[18] > 2 || char::from_u32(unicode).is_none() {
            return Err(invalid("Godot key location or Unicode scalar is invalid"));
        }
    } else {
        if kind == 1 && !(1..=9).contains(&bytes[2]) {
            return Err(invalid("Godot mouse button is invalid"));
        }
        let floats = if kind == 1 {
            &bytes[3..11]
        } else {
            &bytes[2..30]
        };
        for bytes in floats.as_chunks::<4>().0 {
            if !f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]).is_finite() {
                return Err(invalid("Godot input coordinates must be finite"));
            }
        }
    }
    Ok(())
}

pub fn input_message(thread_id: i64, event: &InputEvent) -> io::Result<Message> {
    Ok(Message {
        name: "embed:event".into(),
        thread_id,
        args: vec![Variant::Bytes(encode_input_event(event)?)],
    })
}

/// `DisplayServerMacOSEmbeddedState`'s fixed 32-byte layout, not a Dictionary.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayState {
    pub screen_max_scale: f32,
    pub screen_dpi: f32,
    pub screen_window_scale: f32,
    pub display_id: u32,
    pub screen_max_edr: f64,
    pub screen_max_potential_edr: f64,
}

impl Default for DisplayState {
    fn default() -> Self {
        Self {
            screen_max_scale: 1.0,
            screen_dpi: 96.0,
            screen_window_scale: 1.0,
            display_id: 0,
            screen_max_edr: 1.0,
            screen_max_potential_edr: 1.0,
        }
    }
}

impl DisplayState {
    /// Validate native display bytes after they have crossed the page bridge.
    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() != 32 {
            return Err(invalid("Godot display state must contain exactly 32 bytes"));
        }
        let mut decoder = Decoder {
            bytes,
            offset: 0,
            values: 0,
        };
        let state = Self {
            screen_max_scale: decoder.real(false)? as f32,
            screen_dpi: decoder.real(false)? as f32,
            screen_window_scale: decoder.real(false)? as f32,
            display_id: decoder.word()?,
            screen_max_edr: decoder.real(true)?,
            screen_max_potential_edr: decoder.real(true)?,
        };
        state.encode()?;
        Ok(state)
    }

    pub fn encode(&self) -> io::Result<[u8; 32]> {
        let floats = [
            self.screen_max_scale,
            self.screen_dpi,
            self.screen_window_scale,
        ];
        let doubles = [self.screen_max_edr, self.screen_max_potential_edr];
        if floats.iter().any(|v| !v.is_finite() || *v <= 0.0)
            || doubles.iter().any(|v| !v.is_finite() || *v <= 0.0)
        {
            return Err(invalid(
                "Godot display scales, DPI and EDR must be finite and positive",
            ));
        }
        let mut bytes = [0; 32];
        for (index, value) in floats.iter().enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes[12..16].copy_from_slice(&self.display_id.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.screen_max_edr.to_le_bytes());
        bytes[24..32].copy_from_slice(&self.screen_max_potential_edr.to_le_bytes());
        Ok(bytes)
    }

    pub fn message(&self, thread_id: i64) -> io::Result<Message> {
        Ok(Message {
            name: "embed:ds_state".into(),
            thread_id,
            args: vec![Variant::Bytes(self.encode()?.to_vec())],
        })
    }
}

/// Editor-pixel size: Cocoa view points multiplied by `DisplayState::screen_max_scale`.
/// Unlike input coordinates, these are NOT points. Godot divides this size by the
/// display scale to obtain CALayer bounds, and applies the game's own hiDPI setting
/// to derive its render size. Update display state before size when moving displays.
pub fn window_size_message(thread_id: i64, width: i32, height: i32) -> io::Result<Message> {
    if width <= 0 || height <= 0 {
        return Err(invalid("Godot window size must be positive"));
    }
    Ok(Message {
        name: "embed:window_size".into(),
        thread_id,
        args: vec![Variant::Vector2i(width, height)],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTEXT: &[u8] = include_bytes!("codec_fixtures/context_message.bin");

    fn fixture_values() -> Variant {
        Variant::Array(vec![
            Variant::Nil,
            Variant::Bool(true),
            Variant::Int(-3),
            Variant::Int(i64::MAX),
            Variant::Float(1.5),
            Variant::Float(0.1),
            Variant::String("Godot 日本語".into()),
            Variant::Vector2(1.25, -2.5),
            Variant::Vector2i(-8, 640),
            Variant::Bytes(vec![0, 1, 255]),
            Variant::Array(vec![Variant::String("nested".into())]),
            Variant::Dictionary(vec![(
                Variant::String("enabled".into()),
                Variant::Bool(true),
            )]),
        ])
    }

    #[test]
    fn matches_official_godot_47_variant_bytes_in_both_directions() {
        let fixture = include_bytes!("codec_fixtures/variants.bin");
        assert_eq!(decode_variant(fixture).unwrap(), fixture_values());
        assert_eq!(encode_variant(&fixture_values()).unwrap(), fixture);
    }

    #[test]
    fn preserves_context_and_64_bit_main_thread_from_official_packet() {
        let message = read_message(&mut &CONTEXT[..]).unwrap();
        assert_eq!(message.thread_id, 0x123456789abcdef);
        assert_eq!(context_id(&message).unwrap(), Some(1234567));
        let mut written = Vec::new();
        write_message(
            &mut written,
            &message.name,
            &message.args,
            message.thread_id,
        )
        .unwrap();
        assert_eq!(written, CONTEXT);
        let resize = window_size_message(message.thread_id, 1280, 720).unwrap();
        assert_eq!(resize.name, "embed:window_size");
        assert_eq!(resize.args, [Variant::Vector2i(1280, 720)]);
    }

    #[test]
    fn a_split_or_truncated_packet_never_panics() {
        // `Read` may return less than requested even without reaching EOF.
        struct OneByte<'a>(&'a [u8]);
        impl Read for OneByte<'_> {
            fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
                let count = bytes.len().min(1).min(self.0.len());
                bytes[..count].copy_from_slice(&self.0[..count]);
                self.0 = &self.0[count..];
                Ok(count)
            }
        }
        assert_eq!(
            read_message(&mut OneByte(CONTEXT)).unwrap().name,
            "game_view:set_context_id"
        );
        for end in 0..CONTEXT.len() {
            assert!(
                read_message(&mut &CONTEXT[..end]).is_err(),
                "accepted truncation at {end}"
            );
        }
        let variants = include_bytes!("codec_fixtures/variants.bin");
        for end in 0..variants.len() {
            assert!(
                decode_variant(&variants[..end]).is_err(),
                "accepted Variant truncation at {end}"
            );
        }
    }

    #[test]
    fn unsupported_variant_consumes_only_its_own_packet() {
        let mut frames = vec![4, 0, 0, 0, 24, 0, 1, 0]; // Object-as-ID, deliberately unsupported.
        frames.extend_from_slice(CONTEXT);
        let mut stream = frames.as_slice();
        assert_eq!(
            read_message(&mut stream).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            context_id(&read_message(&mut stream).unwrap()).unwrap(),
            Some(1234567)
        );
        assert!(stream.is_empty());
    }

    #[test]
    fn rejects_malformed_lengths_counts_depth_flags_and_trailing_data() {
        for length in [0, 3, (MAX_FRAME_BYTES + 1) as u32, u32::MAX] {
            assert_eq!(
                read_message(&mut &length.to_le_bytes()[..])
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
        }
        assert!(decode_variant(&[28, 0, 0, 0, 255, 255, 255, 127]).is_err());
        assert!(decode_variant(&[4, 0, 0, 0, 255, 255, 255, 255]).is_err());
        assert!(decode_variant(&[29, 0, 0, 0, 1, 0, 0, 0, 1]).is_err()); // Missing padding.
        assert!(decode_variant(&[4, 0, 0, 0, 1, 0, 0, 0, 255, 0, 0, 0]).is_err());
        assert!(decode_variant(&[0; 8]).is_err());
        assert_eq!(
            decode_variant(&[28, 0, 1, 0]).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        let mut nested = Variant::Nil;
        for _ in 0..=MAX_DEPTH {
            nested = Variant::Array(vec![nested]);
        }
        assert!(encode_variant(&nested).is_err());
        let mut nested_bytes = Vec::new();
        for _ in 0..=MAX_DEPTH {
            nested_bytes.extend_from_slice(&[28, 0, 0, 0, 1, 0, 0, 0]);
        }
        nested_bytes.extend_from_slice(&[0; 4]);
        assert!(decode_variant(&nested_bytes).is_err());
        let too_many = Variant::Array(vec![Variant::Nil; MAX_VALUES]);
        assert!(encode_variant(&too_many).is_err());
    }

    #[test]
    fn accepts_exact_byte_limit_and_rejects_one_byte_over_it() {
        let value = Variant::Bytes(vec![7; MAX_FRAME_BYTES - 8]);
        let encoded = encode_variant(&value).unwrap();
        assert_eq!(encoded.len(), MAX_FRAME_BYTES);
        assert_eq!(decode_variant(&encoded).unwrap(), value);
        assert!(encode_variant(&Variant::Bytes(vec![0; MAX_FRAME_BYTES - 7])).is_err());
        let message =
            encode_message("", &[Variant::Bytes(vec![0; MAX_FRAME_BYTES - 40])], 1).unwrap();
        assert_eq!(message.len(), MAX_FRAME_BYTES + 4);
        assert!(read_message(&mut message.as_slice()).is_ok());
        assert!(encode_message("", &[Variant::Bytes(vec![0; MAX_FRAME_BYTES - 39])], 1).is_err());
    }

    #[test]
    fn decodes_64_bit_vectors_and_rejects_bad_context_identity() {
        let mut vector = (5 | FLAG_64).to_le_bytes().to_vec();
        vector.extend_from_slice(&0.1_f64.to_le_bytes());
        vector.extend_from_slice(&(-0.2_f64).to_le_bytes());
        assert_eq!(
            decode_variant(&vector).unwrap(),
            Variant::Vector2(0.1, -0.2)
        );
        assert_eq!(
            encode_variant(&Variant::Vector2(0.1, -0.2)).unwrap(),
            vector
        );
        for args in [
            vec![],
            vec![Variant::Int(0)],
            vec![Variant::Int(-1)],
            vec![Variant::Int(i64::MAX)],
            vec![Variant::String("5".into())],
        ] {
            assert!(context_id(&Message {
                name: "game_view:set_context_id".into(),
                thread_id: 1,
                args
            })
            .is_err());
        }
        assert!(decode_message(&encode_variant(&Variant::Array(vec![])).unwrap()).is_err());
        assert!(window_size_message(1, 0, 720).is_err());
    }

    #[test]
    fn input_layout_matches_godot_47_scalar_encoder_fixtures() {
        let events = [
            (
                InputEvent::Key(KeyEvent {
                    modifiers: Modifiers {
                        shift: true,
                        meta: true,
                        ..Modifiers::default()
                    },
                    pressed: true,
                    echo: true,
                    keycode: 65,
                    physical_keycode: 81,
                    key_label: 65,
                    unicode: 97,
                    location: 1,
                }),
                include_bytes!("codec_fixtures/key.bin").as_slice(),
            ),
            (
                InputEvent::MouseButton(MouseButtonEvent {
                    modifiers: Modifiers {
                        control: true,
                        ..Modifiers::default()
                    },
                    pressed: true,
                    double_click: true,
                    button: 1,
                    position: [12.5, -4.25],
                    button_mask: 1,
                }),
                include_bytes!("codec_fixtures/mouse_button.bin").as_slice(),
            ),
            (
                InputEvent::MouseMotion(MouseMotionEvent {
                    modifiers: Modifiers {
                        alt: true,
                        ..Modifiers::default()
                    },
                    position: [100.5, 200.25],
                    relative: [-3.5, 4.75],
                    button_mask: 3,
                }),
                include_bytes!("codec_fixtures/mouse_motion.bin").as_slice(),
            ),
        ];
        for (event, fixture) in events {
            let bytes = encode_input_event(&event).unwrap();
            assert_eq!(bytes, fixture);
            validate_input_event(&bytes).unwrap();
            let message = input_message(89, &event).unwrap();
            assert_eq!(message.name, "embed:event");
            assert_eq!(message.thread_id, 89);
            assert_eq!(message.args, [Variant::Bytes(bytes)]);
            for end in 0..fixture.len() {
                assert!(validate_input_event(&fixture[..end]).is_err());
            }
            let mut extra = fixture.to_vec();
            extra.push(0);
            assert!(validate_input_event(&extra).is_err());
        }
    }

    #[test]
    fn rejects_invalid_input_before_godots_unchecked_decoder() {
        let key = KeyEvent {
            unicode: 0xd800,
            ..KeyEvent::default()
        };
        assert!(encode_input_event(&InputEvent::Key(key)).is_err());
        let bad = MouseMotionEvent {
            position: [f32::NAN, 0.0],
            ..MouseMotionEvent::default()
        };
        assert!(encode_input_event(&InputEvent::MouseMotion(bad)).is_err());
        let mut bytes = include_bytes!("codec_fixtures/mouse_motion.bin").to_vec();
        bytes[2..6].copy_from_slice(&f32::INFINITY.to_le_bytes());
        assert!(validate_input_event(&bytes).is_err());
        let mut key = include_bytes!("codec_fixtures/key.bin").to_vec();
        key[1] |= 0x80;
        assert!(validate_input_event(&key).is_err());
        assert!(validate_input_event(&[3; 19]).is_err());
    }

    #[test]
    fn display_state_matches_godot_47_fixed_32_byte_layout() {
        let state = DisplayState {
            screen_max_scale: 2.0,
            screen_dpi: 144.0,
            screen_window_scale: 2.0,
            display_id: 42,
            screen_max_edr: 1.5,
            screen_max_potential_edr: 2.0,
        };
        assert_eq!(
            &state.encode().unwrap(),
            include_bytes!("codec_fixtures/display_state.bin")
        );
        assert_eq!(
            DisplayState::decode(include_bytes!("codec_fixtures/display_state.bin")).unwrap(),
            state
        );
        for length in 0..32 {
            assert!(DisplayState::decode(&[0; 32][..length]).is_err());
        }
        assert!(DisplayState::decode(&[0; 33]).is_err());
        assert!(DisplayState::decode(&[0; 32]).is_err());
        assert_eq!(
            state.message(9).unwrap().args,
            [Variant::Bytes(state.encode().unwrap().to_vec())]
        );
        assert!(DisplayState {
            screen_max_scale: 0.0,
            ..state
        }
        .encode()
        .is_err());
        assert!(DisplayState {
            screen_max_edr: f64::NAN,
            ..state
        }
        .encode()
        .is_err());
    }
}
