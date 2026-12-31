//! What makes the look of a style photo, in four parts: skin, the palette
//! around it, light, and how far skin stands apart from the rest.

use crate::color::{oklab, oklab_to_rgb, to_space, Rgb, Space};

type Lab = [f32; 3];

/// A color's job in the picture. Found for each style on its own: by amount
/// and by how much the color differs from the main one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Main,
    Second,
    Accent,
}

impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Self::Main => "Main",
            Self::Second => "Second",
            Self::Accent => "Accent",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RoleColor {
    pub role: Role,
    /// sRGB, 0..1.
    pub color: Rgb,
    /// Part of the picture without skin, 0..1.
    pub share: f32,
}

/// Skin minus the average of everything else.
#[derive(Clone, Copy, Debug)]
pub struct Separation {
    pub lightness: f32,
    /// The two color axes of Oklab.
    pub color: [f32; 2],
}

impl Separation {
    pub(crate) fn between(skin: Lab, around: Lab) -> Self {
        Self {
            lightness: skin[0] - around[0],
            color: [skin[1] - around[1], skin[2] - around[2]],
        }
    }

    /// Above 0: skin is warmer than what is around it.
    pub fn warmth(&self) -> f32 {
        // The direction of orange, where skin lies.
        self.color[0] * 0.57 + self.color[1] * 0.82
    }

    fn describe(&self) -> String {
        let warm = match self.warmth() {
            w if w > 0.05 => "much warmer than",
            w if w > 0.015 => "warmer than",
            w if w < -0.015 => "cooler than",
            _ => "as warm as",
        };
        let light = match self.lightness {
            l if l > 0.1 => "lighter",
            l if l < -0.1 => "darker",
            _ => "equally bright",
        };
        format!("Skin is {warm} the surroundings, and {light}")
    }
}

#[derive(Clone, Debug)]
pub struct Profile {
    /// Main color first.
    pub palette: Vec<RoleColor>,
    pub skin: Option<Rgb>,
    /// Lightness (Oklab) of shadows, middle and highlights.
    pub light: [f32; 3],
    pub separation: Option<Separation>,
}

impl Profile {
    /// Short lines for people.
    pub fn lines(&self) -> Vec<String> {
        let role = |c: &RoleColor| format!("{}: {}", c.role.name(), color_name(c.color));
        let mut lines = vec![self.palette.iter().map(role).collect::<Vec<_>>().join("   ")];
        let [low, middle, high] = self.light;
        let bright = match middle {
            m if m < 0.35 => "dark",
            m if m < 0.65 => "medium",
            _ => "bright",
        };
        let contrast = match high - low {
            c if c < 0.4 => "soft",
            c if c < 0.65 => "medium",
            _ => "strong",
        };
        let mut text = format!("Light: {bright}, {contrast} contrast");
        if let Some(s) = &self.separation {
            text += &format!("   {}", s.describe());
        }
        lines.push(text);
        lines
    }
}

pub(crate) fn srgb(lab: Lab) -> Rgb {
    to_space(oklab_to_rgb(lab), Space::Srgb)
}

/// A plain name such as "dark teal".
pub fn color_name(color: Rgb) -> String {
    let [l, a, b] = oklab(color);
    let chroma = a.hypot(b);
    let hue = b.atan2(a).to_degrees().rem_euclid(360.0);
    let gray = match l {
        l if l < 0.22 => return "black".into(),
        l if l < 0.42 => "dark gray",
        l if l < 0.7 => "gray",
        l if l < 0.83 => "light gray",
        _ => "white",
    };
    if chroma < 0.01 {
        return gray.into();
    }
    if chroma < 0.028 {
        let cool = (140.0..320.0).contains(&hue);
        return format!("{} {gray}", if cool { "cool" } else { "warm" });
    }
    let name = match hue {
        h if !(20.0..345.0).contains(&h) && l < 0.65 => "magenta",
        h if !(20.0..345.0).contains(&h) => "pink",
        h if h < 40.0 => "red",
        h if h < 85.0 && l < 0.55 => "brown",
        h if h < 85.0 && l > 0.72 && chroma < 0.1 => return "peach".into(),
        h if h < 75.0 => "orange",
        h if h < 115.0 => "yellow",
        h if h < 165.0 => "green",
        h if h < 225.0 => "teal",
        h if h < 285.0 => "blue",
        h if h < 325.0 => "purple",
        _ => "magenta",
    };
    let shade = match l {
        l if l < 0.4 => "dark ",
        l if l > 0.8 => "light ",
        _ => "",
    };
    format!("{shade}{name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_plain() {
        for (color, name) in [
            ([0.98, 0.98, 0.98], "white"),
            ([0.02, 0.02, 0.02], "black"),
            ([0.05, 0.4, 0.42], "teal"),
            ([0.55, 0.05, 0.25], "magenta"),
            ([0.95, 0.82, 0.7], "peach"),
            ([0.22, 0.27, 0.3], "cool dark gray"),
        ] {
            assert!(color_name(color).ends_with(name), "{} for {name}", color_name(color));
        }
    }

    #[test]
    fn warm_skin_on_a_cool_wall() {
        let s = Separation::between(oklab([0.8, 0.6, 0.5]), oklab([0.15, 0.25, 0.3]));
        assert!(s.warmth() > 0.05 && s.lightness > 0.1);
    }
}
