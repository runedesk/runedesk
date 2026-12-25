//! Keeps output from filling the memory.

/// How long an operating system command may be. That is a title, an address or
/// a colour. The emulator remembers all of it and keeps up to 4,096 copies of a
/// title.
const LONGEST: usize = 4_096;
/// Ends what is left of a command that was too long. No address or colour
/// contains this byte, so half of one is never taken for a whole one.
pub const CUT: u8 = 0x7f;

#[derive(Clone, Copy, Default)]
enum Reading {
    #[default]
    Text,
    Escape,
    /// The bytes of the command so far.
    Command(usize),
    TooLong,
}

/// Leaves out what is too much of a command, wherever the output is split.
#[derive(Default)]
pub struct Limit(Reading);

impl Limit {
    /// Hands on everything else, in order.
    pub fn pass(&mut self, bytes: &[u8], mut on: impl FnMut(&[u8])) {
        let mut start = 0;
        for (index, byte) in bytes.iter().enumerate() {
            self.0 = match (self.0, byte) {
                (_, 0x1b) => Reading::Escape,
                (_, 0x18 | 0x1a) => Reading::Text,
                (Reading::Escape, b']') => Reading::Command(0),
                // After these the emulator still waits for the rest.
                (Reading::Escape, 0x00..0x20 | 0x7f..) => Reading::Escape,
                (Reading::Text | Reading::Escape, _) => Reading::Text,
                (Reading::Command(_) | Reading::TooLong, 0x07) => Reading::Text,
                (Reading::Command(LONGEST), _) => {
                    on(&bytes[start..index]);
                    on(&[CUT]);
                    start = index + 1;
                    Reading::TooLong
                }
                (Reading::Command(length), _) => Reading::Command(length + 1),
                (Reading::TooLong, _) => {
                    start = index + 1;
                    Reading::TooLong
                }
            };
        }
        on(&bytes[start..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passed(chunks: &[&[u8]]) -> Vec<u8> {
        let mut limit = Limit::default();
        let mut passed = Vec::new();
        chunks.iter().for_each(|chunk| limit.pass(chunk, |bytes| passed.extend_from_slice(bytes)));
        passed
    }

    #[test]
    fn only_commands_are_cut_and_only_when_they_are_too_long() {
        let long = vec![b'x'; 3 * LONGEST];
        let fine: [&[u8]; 4] = [
            &long,
            b"\x1b[31mred\x1b[0m\x1b]0;title\x07 \x1b]8;;https://a.example/\x1b\\a\x1b]8;;\x1b\\",
            &[b"\x1b]0;".as_slice(), &long[..LONGEST - 2], b"\x07after"].concat(),
            &[b"\x1b[]".as_slice(), &long, b"\x07"].concat(),
        ];
        for output in fine {
            assert!(passed(&[output]) == output);
        }
        for end in [b"\x07after".as_slice(), b"\x1b\\after", b"\x18after", b"\x1b[0mafter"] {
            for start in [b"\x1b]".as_slice(), b"\x1b\x1b\n]", b"\x1b\x7f]", b"\x1b\xc3\xa9]"] {
                let output = [start, &long, end].concat();
                let kept = [start, &long[..LONGEST], b"\x7f", end].concat();
                assert!(passed(&[&output]) == kept);
                assert!(passed(&output.chunks(7).collect::<Vec<_>>()) == kept);
            }
        }
    }
}
