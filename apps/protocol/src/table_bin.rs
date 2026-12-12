use crate::field_constraints::Constraints;

pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    pub(crate) fn u8(&mut self) -> u8 {
        let value = self.bytes[self.offset];
        self.offset += 1;
        value
    }

    pub(crate) fn u16(&mut self) -> u16 {
        let value =
            u16::from_le_bytes(self.bytes[self.offset..self.offset + 2].try_into().unwrap());
        self.offset += 2;
        value
    }

    pub(crate) fn u32(&mut self) -> u32 {
        let value =
            u32::from_le_bytes(self.bytes[self.offset..self.offset + 4].try_into().unwrap());
        self.offset += 4;
        value
    }

    pub(crate) fn i32(&mut self) -> i32 {
        self.u32() as i32
    }

    pub(crate) fn u64(&mut self) -> u64 {
        let value =
            u64::from_le_bytes(self.bytes[self.offset..self.offset + 8].try_into().unwrap());
        self.offset += 8;
        value
    }

    pub(crate) fn i128(&mut self) -> i128 {
        let value = i128::from_le_bytes(
            self.bytes[self.offset..self.offset + 16]
                .try_into()
                .unwrap(),
        );
        self.offset += 16;
        value
    }

    pub(crate) fn str(&mut self) -> &'a str {
        let len = self.u32() as usize;
        let slice = &self.bytes[self.offset..self.offset + len];
        self.offset += len;
        std::str::from_utf8(slice).expect("validated UTF-8 protocol metadata")
    }

    pub(crate) fn constraints(&mut self) -> Constraints {
        let mask = self.u16();
        let integer_min = (mask & (1 << 0) != 0).then(|| self.i128());
        let integer_max = (mask & (1 << 1) != 0).then(|| self.i128());
        let utf16_min = (mask & (1 << 2) != 0).then(|| self.u64());
        let utf16_max = (mask & (1 << 3) != 0).then(|| self.u64());
        let codepoints_min = (mask & (1 << 4) != 0).then(|| self.u64());
        let codepoints_max = (mask & (1 << 5) != 0).then(|| self.u64());
        let utf8_bytes_min = (mask & (1 << 6) != 0).then(|| self.u64());
        let utf8_bytes_max = (mask & (1 << 7) != 0).then(|| self.u64());
        let count_min = (mask & (1 << 8) != 0).then(|| self.u64());
        let count_max = (mask & (1 << 9) != 0).then(|| self.u64());
        Constraints {
            integer_min,
            integer_max,
            utf16_min,
            utf16_max,
            codepoints_min,
            codepoints_max,
            utf8_bytes_min,
            utf8_bytes_max,
            count_min,
            count_max,
        }
    }
}
