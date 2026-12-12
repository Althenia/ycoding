use std::collections::HashSet;

pub(crate) const MAX_ID: u32 = 0x00FF_FFFF;
const CHUNK: usize = 4096;
const REPLY_MAX: usize = 512;
pub(crate) const PLACEHOLDER: char = '\u{10EEEE}';

#[rustfmt::skip]
const DIACRITICS: [char; 297] = [
    '\u{0305}', '\u{030D}', '\u{030E}', '\u{0310}', '\u{0312}', '\u{033D}', '\u{033E}',
    '\u{033F}', '\u{0346}', '\u{034A}', '\u{034B}', '\u{034C}', '\u{0350}', '\u{0351}',
    '\u{0352}', '\u{0357}', '\u{035B}', '\u{0363}', '\u{0364}', '\u{0365}', '\u{0366}',
    '\u{0367}', '\u{0368}', '\u{0369}', '\u{036A}', '\u{036B}', '\u{036C}', '\u{036D}',
    '\u{036E}', '\u{036F}', '\u{0483}', '\u{0484}', '\u{0485}', '\u{0486}', '\u{0487}',
    '\u{0592}', '\u{0593}', '\u{0594}', '\u{0595}', '\u{0597}', '\u{0598}', '\u{0599}',
    '\u{059C}', '\u{059D}', '\u{059E}', '\u{059F}', '\u{05A0}', '\u{05A1}', '\u{05A8}',
    '\u{05A9}', '\u{05AB}', '\u{05AC}', '\u{05AF}', '\u{05C4}', '\u{0610}', '\u{0611}',
    '\u{0612}', '\u{0613}', '\u{0614}', '\u{0615}', '\u{0616}', '\u{0617}', '\u{0657}',
    '\u{0658}', '\u{0659}', '\u{065A}', '\u{065B}', '\u{065D}', '\u{065E}', '\u{06D6}',
    '\u{06D7}', '\u{06D8}', '\u{06D9}', '\u{06DA}', '\u{06DB}', '\u{06DC}', '\u{06DF}',
    '\u{06E0}', '\u{06E1}', '\u{06E2}', '\u{06E4}', '\u{06E7}', '\u{06E8}', '\u{06EB}',
    '\u{06EC}', '\u{0730}', '\u{0732}', '\u{0733}', '\u{0735}', '\u{0736}', '\u{073A}',
    '\u{073D}', '\u{073F}', '\u{0740}', '\u{0741}', '\u{0743}', '\u{0745}', '\u{0747}',
    '\u{0749}', '\u{074A}', '\u{07EB}', '\u{07EC}', '\u{07ED}', '\u{07EE}', '\u{07EF}',
    '\u{07F0}', '\u{07F1}', '\u{07F3}', '\u{0816}', '\u{0817}', '\u{0818}', '\u{0819}',
    '\u{081B}', '\u{081C}', '\u{081D}', '\u{081E}', '\u{081F}', '\u{0820}', '\u{0821}',
    '\u{0822}', '\u{0823}', '\u{0825}', '\u{0826}', '\u{0827}', '\u{0829}', '\u{082A}',
    '\u{082B}', '\u{082C}', '\u{082D}', '\u{0951}', '\u{0953}', '\u{0954}', '\u{0F82}',
    '\u{0F83}', '\u{0F86}', '\u{0F87}', '\u{135D}', '\u{135E}', '\u{135F}', '\u{17DD}',
    '\u{193A}', '\u{1A17}', '\u{1A75}', '\u{1A76}', '\u{1A77}', '\u{1A78}', '\u{1A79}',
    '\u{1A7A}', '\u{1A7B}', '\u{1A7C}', '\u{1B6B}', '\u{1B6D}', '\u{1B6E}', '\u{1B6F}',
    '\u{1B70}', '\u{1B71}', '\u{1B72}', '\u{1B73}', '\u{1CD0}', '\u{1CD1}', '\u{1CD2}',
    '\u{1CDA}', '\u{1CDB}', '\u{1CE0}', '\u{1DC0}', '\u{1DC1}', '\u{1DC3}', '\u{1DC4}',
    '\u{1DC5}', '\u{1DC6}', '\u{1DC7}', '\u{1DC8}', '\u{1DC9}', '\u{1DCB}', '\u{1DCC}',
    '\u{1DD1}', '\u{1DD2}', '\u{1DD3}', '\u{1DD4}', '\u{1DD5}', '\u{1DD6}', '\u{1DD7}',
    '\u{1DD8}', '\u{1DD9}', '\u{1DDA}', '\u{1DDB}', '\u{1DDC}', '\u{1DDD}', '\u{1DDE}',
    '\u{1DDF}', '\u{1DE0}', '\u{1DE1}', '\u{1DE2}', '\u{1DE3}', '\u{1DE4}', '\u{1DE5}',
    '\u{1DE6}', '\u{1DFE}', '\u{20D0}', '\u{20D1}', '\u{20D4}', '\u{20D5}', '\u{20D6}',
    '\u{20D7}', '\u{20DB}', '\u{20DC}', '\u{20E1}', '\u{20E7}', '\u{20E9}', '\u{20F0}',
    '\u{2CEF}', '\u{2CF0}', '\u{2CF1}', '\u{2DE0}', '\u{2DE1}', '\u{2DE2}', '\u{2DE3}',
    '\u{2DE4}', '\u{2DE5}', '\u{2DE6}', '\u{2DE7}', '\u{2DE8}', '\u{2DE9}', '\u{2DEA}',
    '\u{2DEB}', '\u{2DEC}', '\u{2DED}', '\u{2DEE}', '\u{2DEF}', '\u{2DF0}', '\u{2DF1}',
    '\u{2DF2}', '\u{2DF3}', '\u{2DF4}', '\u{2DF5}', '\u{2DF6}', '\u{2DF7}', '\u{2DF8}',
    '\u{2DF9}', '\u{2DFA}', '\u{2DFB}', '\u{2DFC}', '\u{2DFD}', '\u{2DFE}', '\u{2DFF}',
    '\u{A66F}', '\u{A67C}', '\u{A67D}', '\u{A6F0}', '\u{A6F1}', '\u{A8E0}', '\u{A8E1}',
    '\u{A8E2}', '\u{A8E3}', '\u{A8E4}', '\u{A8E5}', '\u{A8E6}', '\u{A8E7}', '\u{A8E8}',
    '\u{A8E9}', '\u{A8EA}', '\u{A8EB}', '\u{A8EC}', '\u{A8ED}', '\u{A8EE}', '\u{A8EF}',
    '\u{A8F0}', '\u{A8F1}', '\u{AAB0}', '\u{AAB2}', '\u{AAB3}', '\u{AAB7}', '\u{AAB8}',
    '\u{AABE}', '\u{AABF}', '\u{AAC1}', '\u{FE20}', '\u{FE21}', '\u{FE22}', '\u{FE23}',
    '\u{FE24}', '\u{FE25}', '\u{FE26}', '\u{10A0F}', '\u{10A38}', '\u{1D185}', '\u{1D186}',
    '\u{1D187}', '\u{1D188}', '\u{1D189}', '\u{1D1AA}', '\u{1D1AB}', '\u{1D1AC}', '\u{1D1AD}',
    '\u{1D242}', '\u{1D243}', '\u{1D244}',
];

pub(crate) const MAX_CELLS: usize = DIACRITICS.len();

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct ImageId(u32);

impl ImageId {
    pub(crate) fn get(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct PlacementId(u32);

impl PlacementId {
    pub(crate) fn get(self) -> u32 {
        self.0
    }
}

#[derive(Debug)]
struct Pool {
    next: u32,
    max: u32,
    live: HashSet<u32>,
}

impl Pool {
    fn new(start: u32, max: u32) -> Self {
        Self {
            next: start.clamp(1, max),
            max,
            live: HashSet::new(),
        }
    }

    fn alloc(&mut self) -> Option<u32> {
        if self.live.len() >= self.max as usize {
            return None;
        }
        loop {
            let id = self.next;
            self.next = if id >= self.max { 1 } else { id + 1 };
            if self.live.insert(id) {
                return Some(id);
            }
        }
    }

    fn release(&mut self, id: u32) {
        self.live.remove(&id);
    }
}

#[derive(Debug)]
pub(crate) struct Ids {
    images: Pool,
    placements: Pool,
}

impl Ids {
    pub(crate) fn new(start: u32) -> Self {
        Self {
            images: Pool::new(start, MAX_ID),
            placements: Pool::new(1, MAX_ID),
        }
    }

    pub(crate) fn image(&mut self) -> Option<ImageId> {
        self.images.alloc().map(ImageId)
    }

    pub(crate) fn placement(&mut self) -> Option<PlacementId> {
        self.placements.alloc().map(PlacementId)
    }

    pub(crate) fn release_image(&mut self, id: ImageId) {
        self.images.release(id.0);
    }

    pub(crate) fn release_placement(&mut self, id: PlacementId) {
        self.placements.release(id.0);
    }

    #[cfg(test)]
    pub(crate) fn live(&self) -> (usize, usize) {
        (self.images.live.len(), self.placements.live.len())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Passthrough {
    None,
    Tmux,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Feature {
    Placeholders,
    Animation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command<'a> {
    Transmit {
        id: ImageId,
        png: &'a [u8],
    },
    Frame {
        id: ImageId,
        png: &'a [u8],
        delay_ms: u32,
    },
    Gap {
        id: ImageId,
        frame: u32,
        delay_ms: u32,
    },
    Animate {
        id: ImageId,
        run: bool,
        loops: u32,
    },
    VirtualPlace {
        id: ImageId,
        placement: PlacementId,
        cols: u16,
        rows: u16,
    },
    DeletePlacement {
        id: ImageId,
        placement: PlacementId,
    },
    DeleteImage {
        id: ImageId,
    },
    Query {
        id: ImageId,
    },
    FeatureQuery {
        id: ImageId,
        feature: Feature,
    },
}

pub(crate) fn encode(command: &Command<'_>, pass: Passthrough, out: &mut Vec<u8>) {
    match *command {
        Command::Transmit { id, png } => chunked(
            out,
            pass,
            &format!("a=t,f=100,t=d,i={},q=2", id.0),
            "q=2",
            png,
        ),
        Command::Frame { id, png, delay_ms } => chunked(
            out,
            pass,
            &format!("a=f,i={},f=100,z={delay_ms},q=2", id.0),
            "a=f,q=2",
            png,
        ),
        Command::Gap {
            id,
            frame,
            delay_ms,
        } => apc(
            out,
            pass,
            &format!("a=a,i={},r={frame},z={delay_ms},q=2", id.0),
            b"",
        ),
        Command::Animate { id, run, loops } => {
            let control = match (run, loops) {
                (false, _) => format!("a=a,i={},s=1,q=2", id.0),
                (true, 0) => format!("a=a,i={},s=3,q=2", id.0),
                (true, loops) => format!("a=a,i={},s=3,v={loops},q=2", id.0),
            };
            apc(out, pass, &control, b"");
        }
        Command::VirtualPlace {
            id,
            placement,
            cols,
            rows,
        } => apc(
            out,
            pass,
            &format!(
                "a=p,U=1,i={},p={},c={cols},r={rows},C=1,q=2",
                id.0, placement.0
            ),
            b"",
        ),
        Command::DeletePlacement { id, placement } => apc(
            out,
            pass,
            &format!("a=d,d=i,i={},p={},q=2", id.0, placement.0),
            b"",
        ),
        Command::DeleteImage { id } => apc(out, pass, &format!("a=d,d=I,i={},q=2", id.0), b""),
        Command::Query { id } => apc(
            out,
            pass,
            &format!("a=q,i={},s=1,v=1,t=d,f=24", id.0),
            b"AAAA",
        ),
        Command::FeatureQuery { id, feature } => {
            let keys = match feature {
                Feature::Placeholders => "e=T,U=1",
                Feature::Animation => "e=f",
            };
            apc(out, pass, &format!("a=q,i={},{keys}", id.0), b"");
        }
    }
}

fn chunked(out: &mut Vec<u8>, pass: Passthrough, first: &str, rest: &str, data: &[u8]) {
    const RAW: usize = CHUNK / 4 * 3;
    let count = data.len().div_ceil(RAW);
    if count <= 1 {
        apc(out, pass, first, &base64(data));
        return;
    }
    let mut encoded = Vec::with_capacity(CHUNK);
    for (index, chunk) in data.chunks(RAW).enumerate() {
        let more = u8::from(index + 1 < count);
        let control = if index == 0 {
            format!("{first},m={more}")
        } else {
            format!("{rest},m={more}")
        };
        encoded.clear();
        encode64(chunk, &mut encoded);
        apc(out, pass, &control, &encoded);
    }
}

fn apc(out: &mut Vec<u8>, pass: Passthrough, control: &str, payload: &[u8]) {
    let mut sequence = Vec::with_capacity(control.len() + payload.len() + 6);
    sequence.extend_from_slice(b"\x1b_G");
    sequence.extend_from_slice(control.as_bytes());
    if !payload.is_empty() {
        sequence.push(b';');
        sequence.extend_from_slice(payload);
    }
    sequence.extend_from_slice(b"\x1b\\");
    match pass {
        Passthrough::None => out.extend_from_slice(&sequence),
        Passthrough::Tmux => {
            out.extend_from_slice(b"\x1bPtmux;");
            for byte in sequence {
                if byte == 0x1b {
                    out.push(0x1b);
                }
                out.push(byte);
            }
            out.extend_from_slice(b"\x1b\\");
        }
    }
}

fn base64(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len().div_ceil(3) * 4);
    encode64(data, &mut out);
    out
}

fn encode64(data: &[u8], out: &mut Vec<u8>) {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for chunk in data.chunks(3) {
        let bytes = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let group = (u32::from(bytes[0]) << 16) | (u32::from(bytes[1]) << 8) | u32::from(bytes[2]);
        for index in 0..4 {
            if index <= chunk.len() {
                out.push(ALPHABET[((group >> (18 - 6 * index)) & 0x3f) as usize]);
            } else {
                out.push(b'=');
            }
        }
    }
}

pub(crate) fn placeholder(row: u16, col: u16) -> Option<String> {
    let row = DIACRITICS.get(usize::from(row))?;
    let col = DIACRITICS.get(usize::from(col))?;
    Some([PLACEHOLDER, *row, *col].iter().collect())
}

pub(crate) fn id_color(id: ImageId) -> (u8, u8, u8) {
    let [_, red, green, blue] = id.0.to_be_bytes();
    (red, green, blue)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplyCode {
    Ok,
    NotFound,
    Invalid,
    NoSpace,
    BadFile,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reply {
    pub(crate) id: u32,
    pub(crate) ok: bool,
    pub(crate) code: ReplyCode,
    pub(crate) feature: Option<u8>,
    pub(crate) placeholders: bool,
}

pub(crate) fn parse_reply(body: &[u8]) -> Option<Reply> {
    if body.len() > REPLY_MAX || !body.iter().all(|byte| (0x20..=0x7e).contains(byte)) {
        return None;
    }
    let text = std::str::from_utf8(body).ok()?;
    let (control, message) = text.split_once(';')?;
    let mut seen = Vec::new();
    let mut id = None;
    let mut feature = None;
    let mut placeholders = false;
    for pair in control.split(',') {
        let (key, value) = pair.split_once('=')?;
        let &[key] = key.as_bytes() else {
            return None;
        };
        if !key.is_ascii_alphabetic()
            || value.is_empty()
            || value.len() > 10
            || !value.bytes().all(|byte| byte.is_ascii_alphanumeric())
            || seen.contains(&key)
        {
            return None;
        }
        seen.push(key);
        match key {
            b'i' => id = Some(value.parse::<u32>().ok().filter(|id| *id != 0)?),
            b'e' => {
                let &[action] = value.as_bytes() else {
                    return None;
                };
                feature = Some(action);
            }
            b'U' => placeholders = value == "1",
            _ => {}
        }
    }
    let code = if message == "OK" {
        ReplyCode::Ok
    } else {
        match message.split_once(':').map_or(message, |(code, _)| code) {
            "ENOENT" => ReplyCode::NotFound,
            "EINVAL" => ReplyCode::Invalid,
            "ENOSPC" => ReplyCode::NoSpace,
            "EBADF" => ReplyCode::BadFile,
            _ => ReplyCode::Other,
        }
    };
    Some(Reply {
        id: id?,
        ok: code == ReplyCode::Ok,
        code,
        feature,
        placeholders,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(command: Command<'_>, pass: Passthrough) -> Vec<u8> {
        let mut out = Vec::new();
        encode(&command, pass, &mut out);
        out
    }

    fn apc_text(body: &str) -> Vec<u8> {
        format!("\x1b_G{body}\x1b\\").into_bytes()
    }

    #[test]
    fn base64_matches_rfc_4648_vectors() {
        for (input, output) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(input.as_bytes()), output.as_bytes());
        }
        assert_eq!(base64(&[0xff, 0xfe, 0xfd]), b"//79");
    }

    #[test]
    fn commands_encode_to_exact_bytes() {
        let id = ImageId(7);
        let placement = PlacementId(3);
        let png = b"\x89PNG";
        let cases = [
            (
                Command::Transmit { id, png },
                "a=t,f=100,t=d,i=7,q=2;iVBORw==",
            ),
            (
                Command::Frame {
                    id,
                    png,
                    delay_ms: 80,
                },
                "a=f,i=7,f=100,z=80,q=2;iVBORw==",
            ),
            (
                Command::Gap {
                    id,
                    frame: 1,
                    delay_ms: 80,
                },
                "a=a,i=7,r=1,z=80,q=2",
            ),
            (
                Command::Animate {
                    id,
                    run: true,
                    loops: 1,
                },
                "a=a,i=7,s=3,v=1,q=2",
            ),
            (
                Command::Animate {
                    id,
                    run: true,
                    loops: 0,
                },
                "a=a,i=7,s=3,q=2",
            ),
            (
                Command::Animate {
                    id,
                    run: false,
                    loops: 1,
                },
                "a=a,i=7,s=1,q=2",
            ),
            (
                Command::VirtualPlace {
                    id,
                    placement,
                    cols: 10,
                    rows: 4,
                },
                "a=p,U=1,i=7,p=3,c=10,r=4,C=1,q=2",
            ),
            (
                Command::DeletePlacement { id, placement },
                "a=d,d=i,i=7,p=3,q=2",
            ),
            (Command::DeleteImage { id }, "a=d,d=I,i=7,q=2"),
            (Command::Query { id }, "a=q,i=7,s=1,v=1,t=d,f=24;AAAA"),
            (
                Command::FeatureQuery {
                    id,
                    feature: Feature::Placeholders,
                },
                "a=q,i=7,e=T,U=1",
            ),
            (
                Command::FeatureQuery {
                    id,
                    feature: Feature::Animation,
                },
                "a=q,i=7,e=f",
            ),
        ];
        for (command, body) in cases {
            assert_eq!(bytes(command, Passthrough::None), apc_text(body), "{body}");
        }
    }

    #[test]
    fn payloads_chunk_at_4096_base64_bytes() {
        let id = ImageId(9);
        let exact = vec![0u8; 3072];
        let one = bytes(Command::Transmit { id, png: &exact }, Passthrough::None);
        assert_eq!(
            one,
            apc_text(&format!("a=t,f=100,t=d,i=9,q=2;{}", "A".repeat(4096)))
        );
        let over = vec![0u8; 3073];
        let two = bytes(Command::Transmit { id, png: &over }, Passthrough::None);
        let mut expected = apc_text(&format!("a=t,f=100,t=d,i=9,q=2,m=1;{}", "A".repeat(4096)));
        expected.extend(apc_text("q=2,m=0;AA=="));
        assert_eq!(two, expected);
        let large = vec![0u8; 3072 * 2 + 1];
        let frames = bytes(
            Command::Frame {
                id,
                png: &large,
                delay_ms: 50,
            },
            Passthrough::None,
        );
        let mut expected = apc_text(&format!("a=f,i=9,f=100,z=50,q=2,m=1;{}", "A".repeat(4096)));
        expected.extend(apc_text(&format!("a=f,q=2,m=1;{}", "A".repeat(4096))));
        expected.extend(apc_text("a=f,q=2,m=0;AA=="));
        assert_eq!(frames, expected);
    }

    #[test]
    fn tmux_passthrough_doubles_inner_escapes() {
        let out = bytes(Command::DeleteImage { id: ImageId(7) }, Passthrough::Tmux);
        assert_eq!(
            out,
            b"\x1bPtmux;\x1b\x1b_Ga=d,d=I,i=7,q=2\x1b\x1b\\\x1b\\".to_vec()
        );
        let over = vec![0u8; 3073];
        let chunks = bytes(
            Command::Transmit {
                id: ImageId(1),
                png: &over,
            },
            Passthrough::Tmux,
        );
        assert_eq!(
            chunks
                .windows(7)
                .filter(|window| window == b"\x1bPtmux;")
                .count(),
            2
        );
    }

    #[test]
    fn placeholders_use_the_kitty_diacritics_table() {
        assert_eq!(MAX_CELLS, 297);
        assert_eq!(
            placeholder(0, 0).as_deref(),
            Some("\u{10EEEE}\u{0305}\u{0305}")
        );
        assert_eq!(
            placeholder(0, 1).as_deref(),
            Some("\u{10EEEE}\u{0305}\u{030D}")
        );
        assert_eq!(
            placeholder(1, 0).as_deref(),
            Some("\u{10EEEE}\u{030D}\u{0305}")
        );
        assert_eq!(
            placeholder(2, 9).as_deref(),
            Some("\u{10EEEE}\u{030E}\u{034A}")
        );
        assert_eq!(
            placeholder(255, 296).as_deref(),
            Some("\u{10EEEE}\u{A8E5}\u{1D244}")
        );
        assert_eq!(placeholder(297, 0), None);
        assert_eq!(placeholder(0, 297), None);
        assert_eq!(id_color(ImageId(0x12_34_56)), (0x12, 0x34, 0x56));
        assert_eq!(id_color(ImageId(42)), (0, 0, 42));
    }

    #[test]
    fn ids_never_reuse_live_values_and_wrap() {
        let mut pool = Pool::new(2, 3);
        assert_eq!(pool.alloc(), Some(2));
        assert_eq!(pool.alloc(), Some(3));
        assert_eq!(pool.alloc(), Some(1));
        assert_eq!(pool.alloc(), None);
        pool.release(3);
        assert_eq!(pool.alloc(), Some(3));
        pool.release(1);
        assert_eq!(pool.alloc(), Some(1));
        let mut ids = Ids::new(MAX_ID);
        let last = ids.image().expect("id");
        let first = ids.image().expect("id");
        assert_eq!((last.get(), first.get()), (MAX_ID, 1));
        ids.release_image(last);
        ids.release_image(first);
        let placement = ids.placement().expect("placement");
        assert_eq!(placement.get(), 1);
        ids.release_placement(placement);
        assert_eq!(Ids::new(0).image().map(ImageId::get), Some(1));
    }

    #[test]
    fn replies_parse_strictly() {
        let ok = parse_reply(b"i=31;OK").expect("reply");
        assert_eq!((ok.id, ok.ok, ok.code), (31, true, ReplyCode::Ok));
        assert_eq!((ok.feature, ok.placeholders), (None, false));
        let missing = parse_reply(b"i=31,p=7;ENOENT:image not found").expect("reply");
        assert_eq!((missing.ok, missing.code), (false, ReplyCode::NotFound));
        let feature = parse_reply(b"i=32,e=T,U=1,C=1;OK").expect("reply");
        assert_eq!((feature.feature, feature.placeholders), (Some(b'T'), true));
        for (body, code) in [
            (&b"i=1;EINVAL:bad"[..], ReplyCode::Invalid),
            (b"i=1;ENOSPC:full", ReplyCode::NoSpace),
            (b"i=1;EBADF:Failed to read image file", ReplyCode::BadFile),
            (b"i=1;EWHAT", ReplyCode::Other),
            (b"i=1;", ReplyCode::Other),
        ] {
            assert_eq!(parse_reply(body).map(|reply| reply.code), Some(code));
        }
        let oversized = [b"i=1;".to_vec(), vec![b'A'; 600]].concat();
        for body in [
            &b""[..],
            b"i=31",
            b"p=3;OK",
            b"i=0;OK",
            b"i=+5;OK",
            b"i=4294967296;OK",
            b"i=1,i=2;OK",
            b"ii=1;OK",
            b"i=1,;OK",
            b"i=1,e=Tf;OK",
            b"i=1;OK\x1b]52;c;aGk=\x07",
            b"i=1;OK\n",
            "i=1;\u{e9}".as_bytes(),
            &oversized,
        ] {
            assert_eq!(parse_reply(body), None, "{body:?}");
        }
    }
}
