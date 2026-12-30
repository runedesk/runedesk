//! Keeps output from filling the memory, and takes out what programs say about pictures.

/// How long an operating system command may be. That is a title, an address or
/// a colour. The emulator remembers all of it and keeps up to 4,096 copies of a
/// title.
const LONGEST: usize = 4_096;
/// Ends what is left of a command that was too long. No address or colour
/// contains this byte, so half of one is never taken for a whole one.
pub const CUT: u8 = 0x7f;
/// How long one command about a picture may be. Programs should send a large picture in many
/// short ones, but not all of them do.
const LONGEST_GRAPHICS: usize = 24 * 1024 * 1024;
/// How much room for such commands is kept between two of them.
const USUAL_GRAPHICS: usize = 64 * 1024;

#[derive(Clone, Copy, Default)]
enum Reading {
    #[default]
    Text,
    Escape,
    /// The bytes of the command so far.
    Command(usize),
    TooLong,
    /// The next byte tells whether this is about a picture.
    Application,
    Graphics,
    /// An escape character that may be the end of it.
    GraphicsEscape,
}

/// What comes out of the output, in order.
pub enum Piece<'a> {
    /// For the emulator.
    Output(&'a [u8]),
    /// A command about a picture, without what is around it. The emulator does not know them.
    Graphics(&'a [u8]),
}

/// Leaves out what is too much of a command, wherever the output is split.
#[derive(Default)]
pub struct Limit {
    reading: Reading,
    graphics: Vec<u8>,
}

impl Limit {
    pub fn pass(&mut self, bytes: &[u8], mut on: impl FnMut(Piece)) {
        let mut start = 0;
        for (index, byte) in bytes.iter().enumerate() {
            self.reading = match (self.reading, byte) {
                (Reading::Graphics, 0x1b) => Reading::GraphicsEscape,
                (Reading::GraphicsEscape, b'\\') => {
                    on(Piece::Output(&bytes[start..=index]));
                    start = index + 1;
                    if self.graphics.len() <= LONGEST_GRAPHICS {
                        on(Piece::Graphics(&self.graphics));
                    }
                    self.graphics.clear();
                    self.graphics.shrink_to(USUAL_GRAPHICS);
                    Reading::Text
                }
                (_, 0x1b) => Reading::Escape,
                (_, 0x18 | 0x1a) => Reading::Text,
                (Reading::Escape | Reading::GraphicsEscape, b']') => Reading::Command(0),
                (Reading::Escape | Reading::GraphicsEscape, b'_') => Reading::Application,
                // After these the emulator still waits for the rest.
                (Reading::Escape | Reading::GraphicsEscape, 0x00..0x20 | 0x7f..) => Reading::Escape,
                (Reading::Application, b'G') => {
                    on(Piece::Output(&bytes[start..index]));
                    start = index + 1;
                    self.graphics.clear();
                    Reading::Graphics
                }
                (Reading::Graphics, _) => {
                    // One more tells that it was too long.
                    if self.graphics.len() <= LONGEST_GRAPHICS {
                        self.graphics.push(*byte);
                    }
                    start = index + 1;
                    Reading::Graphics
                }
                (
                    Reading::Text
                    | Reading::Escape
                    | Reading::Application
                    | Reading::GraphicsEscape,
                    _,
                ) => Reading::Text,
                (Reading::Command(_) | Reading::TooLong, 0x07) => Reading::Text,
                (Reading::Command(LONGEST), _) => {
                    on(Piece::Output(&bytes[start..index]));
                    on(Piece::Output(&[CUT]));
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
        on(Piece::Output(&bytes[start..]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passed(chunks: &[&[u8]]) -> Vec<u8> {
        let mut limit = Limit::default();
        let mut passed = Vec::new();
        for chunk in chunks {
            limit.pass(chunk, |piece| match piece {
                Piece::Output(bytes) => passed.extend_from_slice(bytes),
                Piece::Graphics(command) => {
                    passed.extend([b"<", command, b">"].concat());
                }
            });
        }
        passed
    }

    #[test]
    fn commands_about_pictures_come_out_whole_and_in_their_place() {
        let output = b"a\x1b_Ga=T,i=1;QUJD\x1b\\b\x1b_Xno\x1b\\c\x1b_Ga=d\x1b\\";
        let expected = b"a\x1b_\x1b\\<a=T,i=1;QUJD>b\x1b_Xno\x1b\\c\x1b_\x1b\\<a=d>";
        for size in 1..=output.len() {
            assert_eq!(passed(&output.chunks(size).collect::<Vec<_>>()), expected, "{size}");
        }
    }

    #[test]
    fn a_command_about_a_picture_that_is_broken_off_or_too_long_is_dropped() {
        assert_eq!(passed(&[b"\x1b_Ga=T;QUJD\x18x"]), b"\x1b_\x18x");
        assert_eq!(passed(&[b"\x1b_Ga=T;QUJD\x1b[1mx\x1b\\"]), b"\x1b_\x1b[1mx\x1b\\");
        let long = vec![b'A'; LONGEST_GRAPHICS + 10];
        let output = [b"\x1b_G".as_slice(), &long, b"\x1b\\x\x1b_Ga=q\x1b\\"].concat();
        assert!(passed(&[&output]) == b"\x1b_\x1b\\x\x1b_\x1b\\<a=q>");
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
