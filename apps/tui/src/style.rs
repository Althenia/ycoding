#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum Color {
    #[default]
    Reset,
    DarkGrey,
    Accent,
    Sun,
    OnAccent,
    Rgb {
        r: u8,
        g: u8,
        b: u8,
    },
    AnsiValue(u8),
}

impl Color {
    pub(crate) const fn dark(self) -> Self {
        match self {
            Self::Accent => crate::chrome::SUCCESS,
            Self::Sun => crate::chrome::ERROR,
            Self::OnAccent => crate::chrome::BACKGROUND,
            other => other,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum Attribute {
    Bold,
    Dim,
    Italic,
    Underlined,
    Reverse,
    Hidden,
}

impl Attribute {
    const fn bit(self) -> u8 {
        1 << self as u8
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct Attributes(u8);

impl Attributes {
    pub(crate) fn has(self, attribute: Attribute) -> bool {
        self.0 & attribute.bit() != 0
    }

    pub(crate) fn set(&mut self, attribute: Attribute) {
        self.0 |= attribute.bit();
    }
}

impl From<Attribute> for Attributes {
    fn from(attribute: Attribute) -> Self {
        Self(attribute.bit())
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct ContentStyle {
    pub foreground_color: Option<Color>,
    pub background_color: Option<Color>,
    pub underline_color: Option<Color>,
    pub attributes: Attributes,
    pub tint: u8,
    pub backdrops: u8,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_are_independent_flags() {
        let mut attributes = Attributes::from(Attribute::Bold);
        attributes.set(Attribute::Hidden);
        assert!(attributes.has(Attribute::Bold) && attributes.has(Attribute::Hidden));
        assert!(!attributes.has(Attribute::Dim));
    }
}
