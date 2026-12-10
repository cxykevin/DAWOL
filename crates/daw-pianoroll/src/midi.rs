// SPDX-License-Identifier: AGPL-3.0-or-later

//! Minimal Standard MIDI File reader/writer for piano-roll notes.
//!
//! Only format 0/1, PPQ division and note on/off events are interpreted.
//! Tempo, controllers, sysex and SMPTE division are deliberately ignored; the
//! project owns tempo in `daw-model`.

use std::collections::BTreeMap;
use std::fmt;

use daw_model::Note;

/// Error raised for malformed or unsupported MIDI files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MidiError {
    Truncated,
    BadHeader,
    UnsupportedFormat,
    UnsupportedDivision,
    BadTrack,
}

impl fmt::Display for MidiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Truncated => "truncated MIDI data",
            Self::BadHeader => "bad MIDI header",
            Self::UnsupportedFormat => "unsupported MIDI format",
            Self::UnsupportedDivision => "unsupported MIDI division",
            Self::BadTrack => "bad MIDI track",
        })
    }
}

impl std::error::Error for MidiError {}

#[derive(Debug, Clone, Copy)]
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn u8(&mut self) -> Result<u8, MidiError> {
        let byte = *self.bytes.get(self.pos).ok_or(MidiError::Truncated)?;
        self.pos += 1;
        Ok(byte)
    }

    fn u16(&mut self) -> Result<u16, MidiError> {
        let hi = u16::from(self.u8()?);
        let lo = u16::from(self.u8()?);
        Ok(hi << 8 | lo)
    }

    fn u32(&mut self) -> Result<u32, MidiError> {
        let a = u32::from(self.u8()?);
        let b = u32::from(self.u8()?);
        let c = u32::from(self.u8()?);
        let d = u32::from(self.u8()?);
        Ok(a << 24 | b << 16 | c << 8 | d)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], MidiError> {
        let end = self.pos.checked_add(len).ok_or(MidiError::Truncated)?;
        let slice = self.bytes.get(self.pos..end).ok_or(MidiError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    fn vlq(&mut self) -> Result<u64, MidiError> {
        let mut value = 0u64;
        for _ in 0..4 {
            let byte = self.u8()?;
            value = (value << 7) | u64::from(byte & 0x7F);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(MidiError::BadTrack)
    }
}

/// Parses a Standard MIDI File into notes.  All tracks are merged into one
/// note list; IDs are assigned as `m1`, `m2`, ...
pub fn parse_smf(bytes: &[u8]) -> Result<Vec<Note>, MidiError> {
    let mut reader = Reader::new(bytes);
    if reader.take(4)? != b"MThd" {
        return Err(MidiError::BadHeader);
    }
    let header_len = reader.u32()? as usize;
    if header_len < 6 {
        return Err(MidiError::BadHeader);
    }
    let format = reader.u16()?;
    if format > 1 {
        return Err(MidiError::UnsupportedFormat);
    }
    let tracks = reader.u16()?;
    let division = reader.u16()?;
    if division & 0x8000 != 0 {
        return Err(MidiError::UnsupportedDivision);
    }
    if division == 0 {
        return Err(MidiError::UnsupportedDivision);
    }
    let mut skip = header_len.saturating_sub(6);
    while skip > 0 {
        let _ = reader.u8()?;
        skip -= 1;
    }

    let mut notes = Vec::new();
    let mut next_id = 1u64;
    for _ in 0..tracks {
        let id = reader.take(4)?;
        let len = reader.u32()? as usize;
        let payload = reader.take(len)?;
        if id == b"MTrk" {
            parse_track(payload, &mut notes, &mut next_id)?;
        }
    }
    Ok(notes)
}

fn parse_track(payload: &[u8], notes: &mut Vec<Note>, next_id: &mut u64) -> Result<(), MidiError> {
    let mut reader = Reader::new(payload);
    let mut tick = 0u64;
    let mut running: Option<u8> = None;
    let mut pending: BTreeMap<u8, Vec<(u64, u8)>> = BTreeMap::new();

    while reader.remaining() > 0 {
        tick = tick.saturating_add(reader.vlq()?);
        let first = reader.u8()?;
        let status = if first & 0x80 != 0 {
            running = Some(first);
            first
        } else {
            let status = running.ok_or(MidiError::BadTrack)?;
            reader.pos -= 1;
            status
        };
        match status {
            0xFF => {
                let kind = reader.u8()?;
                let len = reader.vlq()? as usize;
                let _ = reader.take(len)?;
                if kind == 0x2F {
                    break;
                }
                continue;
            }
            0xF0 | 0xF7 => {
                let len = reader.vlq()? as usize;
                let _ = reader.take(len)?;
                continue;
            }
            _ => {}
        }
        let kind = status & 0xF0;
        let data_len = match kind {
            0xC0 | 0xD0 => 1,
            0x80..=0xE0 => 2,
            _ => return Err(MidiError::BadTrack),
        };
        let mut data = [0u8; 2];
        for slot in data.iter_mut().take(data_len) {
            *slot = reader.u8()?;
        }
        match kind {
            0x90 if data[1] > 0 => {
                pending
                    .entry(data[0] & 0x7F)
                    .or_default()
                    .push((tick, data[1].min(127)));
            }
            0x80 | 0x90 => {
                let pitch = data[0] & 0x7F;
                let mut stack = pending.remove(&pitch).unwrap_or_default();
                if let Some((start, velocity)) = stack.pop() {
                    if !stack.is_empty() {
                        pending.insert(pitch, stack);
                    }
                    notes.push(Note::new(
                        format!("m{next_id}"),
                        pitch,
                        start,
                        tick.saturating_sub(start).max(1),
                        velocity,
                    ));
                    *next_id = next_id.saturating_add(1);
                }
            }
            _ => {}
        }
    }

    for (pitch, stack) in pending {
        for (start, velocity) in stack {
            notes.push(Note::new(format!("m{next_id}"), pitch, start, 1, velocity));
            *next_id = next_id.saturating_add(1);
        }
    }
    Ok(())
}

/// Writes notes as a format-0 SMF with one track.
pub fn write_smf(notes: &[Note], ppq: u16) -> Result<Vec<u8>, MidiError> {
    if ppq == 0 || ppq & 0x8000 != 0 {
        return Err(MidiError::UnsupportedDivision);
    }
    let mut events: Vec<(u64, u8, u8, u8)> = Vec::with_capacity(notes.len() * 2);
    for note in notes {
        events.push((
            note.tick,
            1,
            note.pitch.min(127),
            note.velocity.clamp(1, 127),
        ));
        events.push((
            note.tick.saturating_add(note.dur),
            0,
            note.pitch.min(127),
            0,
        ));
    }
    events.sort_unstable();

    let mut track = Vec::new();
    let mut last_tick = 0u64;
    for (tick, order, pitch, velocity) in events {
        write_vlq(tick.saturating_sub(last_tick), &mut track);
        last_tick = tick;
        let status = if order == 1 { 0x90 } else { 0x80 };
        track.push(status);
        track.push(pitch);
        track.push(velocity);
    }
    write_vlq(0, &mut track);
    track.extend_from_slice(&[0xFF, 0x2F, 0x00]);

    let mut out = Vec::with_capacity(14 + 8 + track.len());
    out.extend_from_slice(b"MThd");
    out.extend_from_slice(&6u32.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&ppq.to_be_bytes());
    out.extend_from_slice(b"MTrk");
    out.extend_from_slice(&(track.len() as u32).to_be_bytes());
    out.extend_from_slice(&track);
    Ok(out)
}

fn write_vlq(mut value: u64, out: &mut Vec<u8>) {
    let mut buffer = [0u8; 4];
    let mut index = 3;
    buffer[index] = (value & 0x7F) as u8;
    value >>= 7;
    while value > 0 && index > 0 {
        index -= 1;
        buffer[index] = ((value & 0x7F) as u8) | 0x80;
        value >>= 7;
    }
    out.extend_from_slice(&buffer[index..]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_notes_through_smf() {
        let notes = vec![
            Note::new("a", 60, 0, 240, 100),
            Note::new("b", 64, 480, 120, 90),
            Note::new("c", 67, 960, 960, 127),
        ];
        let bytes = write_smf(&notes, 960).unwrap();
        let parsed = parse_smf(&bytes).unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].pitch, 60);
        assert_eq!(parsed[0].tick, 0);
        assert_eq!(parsed[0].dur, 240);
        assert_eq!(parsed[2].velocity, 127);
        assert_eq!(parsed[2].dur, 960);
    }

    #[test]
    fn handles_running_status_and_note_off_velocity_zero() {
        let mut track = Vec::new();
        track.extend_from_slice(&[0x00, 0x90, 60, 100]);
        track.extend_from_slice(&[0x83, 0x60, 60, 0]);
        track.extend_from_slice(&[0x00, 0x80, 60, 0]);
        track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"MThd");
        bytes.extend_from_slice(&6u32.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&960u16.to_be_bytes());
        bytes.extend_from_slice(b"MTrk");
        bytes.extend_from_slice(&(track.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&track);
        let parsed = parse_smf(&bytes).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].dur, 480);
    }

    #[test]
    fn rejects_malformed_and_smpte_files() {
        assert_eq!(parse_smf(b"no").unwrap_err(), MidiError::Truncated);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"MThd");
        bytes.extend_from_slice(&6u32.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&0xE728u16.to_be_bytes());
        assert_eq!(
            parse_smf(&bytes).unwrap_err(),
            MidiError::UnsupportedDivision
        );
        assert_eq!(
            write_smf(&[Note::new("a", 60, 0, 1, 100)], 0).unwrap_err(),
            MidiError::UnsupportedDivision
        );
    }

    #[test]
    fn empty_track_is_valid() {
        let bytes = write_smf(&[], 960).unwrap();
        assert!(parse_smf(&bytes).unwrap().is_empty());
    }

    #[test]
    fn vlq_round_trip() {
        for value in [0u64, 1, 127, 128, 16_384, 1_000_000] {
            let mut bytes = Vec::new();
            write_vlq(value, &mut bytes);
            let mut reader = Reader::new(&bytes);
            assert_eq!(reader.vlq().unwrap(), value);
        }
    }
}
