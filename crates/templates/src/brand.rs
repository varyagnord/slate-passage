use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

pub const MASTER: &str =
    include_str!("../../../docs/design/references/logo-planet-living-earth.svg");
#[derive(Deserialize, Serialize)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub favorite: bool,
    pub tokens: Colors,
}
#[derive(Deserialize)]
struct Book {
    admin_theme_presets: Vec<Preset>,
}
pub static PRESETS: LazyLock<Vec<Preset>> = LazyLock::new(|| {
    serde_json::from_str::<Book>(include_str!("../../../docs/design/design-tokens.json"))
        .expect("checked brandbook tokens")
        .admin_theme_presets
});

pub const LOOKS: &[(&str, &str)] = &[
    ("planet", "Живая Земля"),
    ("look-1", "А · Золотая орбита"),
    ("look-2", "Б · Колёса"),
    ("look-3", "В · За модулями"),
    ("look-4", "Г · Корзинка"),
    ("look-5", "Д · Янтарная орбита"),
    ("look-6", "Е · Прогулка"),
    ("look-7", "Ж · Модули"),
    ("look-8", "З · Скидка"),
    ("look-9", "В наушниках"),
    ("look-10", "Орбита-улыбка"),
    ("look-11", "На скутере"),
    ("look-12", "Шопер"),
    ("docs", "С книгой"),
    ("winter", "Зимняя шапка"),
    ("newyear", "Новогодний · Колпак и снежинки"),
    ("spring", "С цветами"),
    ("release", "Релиз"),
    ("custom", "Свой логотип"),
];

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Colors {
    pub accent: String,
    pub accent_warm: String,
    pub accent_earth: String,
    pub canvas: String,
    pub surface_warm: String,
    pub border: String,
}
impl Default for Colors {
    fn default() -> Self {
        Self {
            accent: "#1D4ED8".into(),
            accent_warm: "#FF5E2B".into(),
            accent_earth: "#22C55E".into(),
            canvas: "#FFFFFF".into(),
            surface_warm: "#FFEDE0".into(),
            border: "#F0DDD1".into(),
        }
    }
}

fn rgb(hex: &str) -> Option<[u8; 3]> {
    let v = hex.strip_prefix('#')?;
    if v.len() != 6 || !v.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some([
        u8::from_str_radix(&v[..2], 16).ok()?,
        u8::from_str_radix(&v[2..4], 16).ok()?,
        u8::from_str_radix(&v[4..], 16).ok()?,
    ])
}
fn luminance(rgb: [u8; 3]) -> f64 {
    let [r, g, b] = rgb.map(|v| {
        let v = f64::from(v) / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}
fn contrast(a: f64, b: f64) -> f64 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

impl Colors {
    pub fn valid(&self) -> bool {
        [
            &self.accent,
            &self.accent_warm,
            &self.accent_earth,
            &self.border,
        ]
        .iter()
        .all(|v| rgb(v).is_some())
            && [&self.canvas, &self.surface_warm].iter().all(|v| {
                rgb(v).is_some_and(|c| {
                    contrast(luminance(c), luminance([92; 3])) >= 4.5
                        && luminance(c) > luminance([92; 3])
                })
            })
    }
    fn action(&self) -> String {
        let mut c = rgb(&self.accent).unwrap_or([29, 78, 216]);
        let bg = [&self.canvas, &self.surface_warm]
            .iter()
            .filter_map(|s| rgb(s))
            .map(luminance)
            .fold(1., f64::min);
        while contrast(bg, luminance(c)) < 4.5 || luminance(c) > bg {
            c = c.map(|v| v.saturating_sub(1));
        }
        format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
    }
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Brand {
    pub preset: String,
    pub colors: Colors,
    pub radius: u8,
    pub logo_size: u8,
    pub favorites: Vec<String>,
    pub logo: String,
    pub custom_url: String,
    pub tint: bool,
    pub docs_logo: bool,
    pub seasonal: bool,
    pub winter_from: String,
    pub winter_to: String,
    pub spring_from: String,
    pub spring_to: String,
}
impl Default for Brand {
    fn default() -> Self {
        Self {
            preset: "cobalt_peach".into(),
            colors: PRESETS
                .iter()
                .find(|p| p.id == "cobalt_peach")
                .expect("vivid peach theme")
                .tokens
                .clone(),
            radius: 14,
            logo_size: 48,
            favorites: PRESETS
                .iter()
                .filter(|p| p.favorite)
                .map(|p| p.id.clone())
                .collect(),
            logo: "planet".into(),
            custom_url: String::new(),
            tint: false,
            docs_logo: true,
            seasonal: false,
            winter_from: "12-20".into(),
            winter_to: "01-10".into(),
            spring_from: "03-06".into(),
            spring_to: "03-09".into(),
        }
    }
}
fn day_valid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 5 || b[2] != b'-' || ![b[0], b[1], b[3], b[4]].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let month = &s[..2];
    let day = &s[3..];
    let last = match month {
        "02" => "29",
        "04" | "06" | "09" | "11" => "30",
        "01" | "03" | "05" | "07" | "08" | "10" | "12" => "31",
        _ => return false,
    };
    day >= "01" && day <= last
}
fn within(day: &str, from: &str, to: &str) -> bool {
    if from <= to {
        day >= from && day <= to
    } else {
        day >= from || day <= to
    }
}
impl Brand {
    pub fn valid(&self) -> bool {
        let known = |id: &str| PRESETS.iter().any(|p| p.id == id);
        known(&self.preset)
            && self.colors.valid()
            && matches!(self.logo_size, 38 | 48 | 56)
            && matches!(self.radius, 8 | 14 | 18)
            && LOOKS.iter().any(|l| l.0 == self.logo)
            && (self.logo != "custom" || !self.custom_url.is_empty())
            && self.favorites.len() <= PRESETS.len()
            && self
                .favorites
                .iter()
                .enumerate()
                .all(|(i, f)| known(f) && !self.favorites[..i].contains(f))
            && [
                &self.winter_from,
                &self.winter_to,
                &self.spring_from,
                &self.spring_to,
            ]
            .iter()
            .all(|d| day_valid(d))
            && ![&self.winter_from, &self.winter_to]
                .iter()
                .any(|d| within(d, &self.spring_from, &self.spring_to))
            && ![&self.spring_from, &self.spring_to]
                .iter()
                .any(|d| within(d, &self.winter_from, &self.winter_to))
    }
    pub fn skin(&self, docs: bool, day: &str) -> &str {
        if self.seasonal && day_valid(day) {
            if within(day, &self.winter_from, &self.winter_to) {
                return "winter";
            }
            if within(day, &self.spring_from, &self.spring_to) {
                return "spring";
            }
        }
        if docs && self.docs_logo {
            "docs"
        } else {
            &self.logo
        }
    }
    pub fn style(&self) -> String {
        let c = &self.colors;
        if !c.valid() {
            return String::new();
        }
        format!(
            "--canvas:{};--surface-warm:{};--border:{};--accent:{};--accent-hover:color-mix(in srgb,var(--accent),black 16%);--brand-ocean:{};--accent-warm:{};--accent-earth:{};--brand-radius:{}px;--brand-mark-size:{}px",
            c.canvas,
            c.surface_warm,
            c.border,
            c.action(),
            c.accent,
            c.accent_warm,
            c.accent_earth,
            self.radius,
            self.logo_size
        )
    }
    pub fn logo_url(&self, docs: bool, day: &str) -> String {
        match self.skin(docs, day) {
            "planet" => String::new(),
            "custom" => self.custom_url.clone(),
            skin => super::asset_url(&format!("/static/brand/{skin}.avif")).to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn presets_and_contrast() {
        for p in PRESETS.iter() {
            assert!(p.tokens.valid());
            let fg = luminance(rgb(&p.tokens.action()).unwrap());
            for bg in [&p.tokens.canvas, &p.tokens.surface_warm] {
                assert!(contrast(fg, luminance(rgb(bg).unwrap())) >= 4.5);
            }
        }
        assert!(Brand::default().valid());
        let mut b = Brand::default();
        b.colors.border = "#eee;background:red".into();
        assert!(!b.valid());
    }
    #[test]
    fn annual_dates() {
        let mut b = Brand {
            seasonal: true,
            ..Default::default()
        };
        assert_eq!(b.skin(true, "01-01"), "winter");
        assert_eq!(b.skin(false, "03-09"), "spring");
        assert_eq!(b.skin(true, "02-28"), "docs");
        assert_eq!(b.skin(false, "01-11"), "planet");
        b.spring_from = "01-10".into();
        assert!(!b.valid());
        assert!(!day_valid("02-30"));
    }
}

#[cfg(test)]
mod logo_sizes {
    use super::*;
    #[test]
    fn stored_legacy_theme_and_every_supported_size() {
        let mut b: Brand = serde_json::from_str("{}").unwrap();
        assert_eq!(b.logo_size, 48);
        for size in [38, 48, 56] {
            b.logo_size = size;
            assert!(b.valid());
            assert!(b.style().contains(&format!("--brand-mark-size:{size}px")));
        }
        b.logo_size = 57;
        assert!(!b.valid());
    }
}


#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedBrandLogoView {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub media_url: String,
    pub created_at: String,
}
