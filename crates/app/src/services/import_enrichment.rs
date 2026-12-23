//! Unique, trustworthy module presentation during import & editing:
//! 1. Non-distorted 1280x720 branded catalog cover framing (never mirrors or crops UI).
//! 2. SEO-safe media filenames, descriptive alt texts and captions.
//! 3. Fact-grounded summary, verified compatibility table & author-reviewed FAQ drafts.
//! 4. Optional AI draft helper with hard token-level fact checking (never auto-saves).

use image::{
    DynamicImage, GenericImageView, Rgba, RgbaImage,
    imageops::{self, FilterType},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

use crate::{
    services::ai_provider::{self, Provider},
    state::AppState,
};

pub const MAX_FAQ_PAIRS: usize = 12;
pub const COVER_WIDTH: u32 = 1280;
pub const COVER_HEIGHT: u32 = 720;

/// Transliterate Russian/Cyrillic text into a strict ASCII lowercase SEO slug.
/// Safe for URLs and `Content-Disposition` filenames (never contains `/`, `..`, or control chars).
pub fn seo_media_slug(raw: &str, role: &str, index: usize) -> String {
    let mut out = String::with_capacity(64);
    let mut last_dash = true;
    for ch in raw.chars() {
        let piece = transliterate_char(ch);
        for c in piece.chars() {
            if c.is_ascii_alphanumeric() {
                out.push(c.to_ascii_lowercase());
                last_dash = false;
            } else if !last_dash {
                out.push('-');
                last_dash = true;
            }
            if out.len() >= 48 {
                break;
            }
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    let base = if trimmed.is_empty() {
        "opencart-module"
    } else {
        trimmed
    };
    let clean_role: String = role
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .map(|c| c.to_ascii_lowercase())
        .take(16)
        .collect();
    let suffix = match clean_role.as_str() {
        "cover" => "cover".to_owned(),
        "branded-cover" | "card" => "opencart-cover".to_owned(),
        "screen" | "screenshot" => format!("screen-{}", index.max(1)),
        "" => format!("image-{}", index.max(1)),
        other => other.to_owned(),
    };
    format!("{base}-{suffix}")
}

fn transliterate_char(ch: char) -> &'static str {
    match ch.to_ascii_lowercase() {
        'a' => "a",
        'b' => "b",
        'c' => "c",
        'd' => "d",
        'e' => "e",
        'f' => "f",
        'g' => "g",
        'h' => "h",
        'i' => "i",
        'j' => "j",
        'k' => "k",
        'l' => "l",
        'm' => "m",
        'n' => "n",
        'o' => "o",
        'p' => "p",
        'q' => "q",
        'r' => "r",
        's' => "s",
        't' => "t",
        'u' => "u",
        'v' => "v",
        'w' => "w",
        'x' => "x",
        'y' => "y",
        'z' => "z",
        '0' => "0",
        '1' => "1",
        '2' => "2",
        '3' => "3",
        '4' => "4",
        '5' => "5",
        '6' => "6",
        '7' => "7",
        '8' => "8",
        '9' => "9",
        '-' | '_' | ' ' | '.' | '/' => "-",
        _ => match ch.to_lowercase().next().unwrap_or(ch) {
            'а' => "a",
            'б' => "b",
            'в' => "v",
            'г' => "g",
            'д' => "d",
            'е' | 'ё' => "e",
            'ж' => "zh",
            'з' => "z",
            'и' | 'й' => "i",
            'к' => "k",
            'л' => "l",
            'м' => "m",
            'н' => "n",
            'о' => "o",
            'п' => "p",
            'р' => "r",
            'с' => "s",
            'т' => "t",
            'у' => "u",
            'ф' => "f",
            'х' => "h",
            'ц' => "ts",
            'ч' => "ch",
            'ш' => "sh",
            'щ' => "sch",
            'ы' => "y",
            'э' => "e",
            'ю' => "yu",
            'я' => "ya",
            'ъ' | 'ь' => "",
            _ => "-",
        },
    }
}

/// Build descriptive SEO alt/caption text for module cover and screenshots.
pub fn seo_image_alt(
    title: &str,
    category: &str,
    builds: &[String],
    role: &str,
    index: usize,
) -> String {
    let clean_title: String = title.trim().chars().take(90).collect();
    let clean_cat = category.trim();
    let compat = if builds.is_empty() {
        "OpenCart".to_owned()
    } else {
        builds.iter().take(2).cloned().collect::<Vec<_>>().join(", ")
    };
    let head = if clean_cat.is_empty() {
        format!("{clean_title} для {compat}")
    } else {
        format!("{clean_title} — {clean_cat} для {compat}")
    };
    let out = match role {
        "cover" | "branded-cover" => format!("{head} · обложка"),
        _ => format!("{head} · скриншот {}", index.max(1)),
    };
    out.chars().take(180).collect()
}

/// Validate a strict lowercase ASCII SEO filename segment.
pub fn is_valid_seo_slug(slug: &str) -> bool {
    (1..=96).contains(&slug.len())
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !slug.starts_with('-')
        && !slug.ends_with('-')
        && !slug.contains("--")
}

/// Compose a crisp, **non-distorted, non-mirrored** 1280×720 branded catalog cover
/// placing the original screenshot inside a rounded showcase frame on the Мир OpenCart
/// navy canvas (`#0c2046` → `#081632`) with an amber `#ffb220` corner pill mark.
///
/// Pure pixel composition via `image::RgbaImage` avoids any runtime font dependency.
pub fn compose_branded_cover(source: &RgbaImage) -> RgbaImage {
    let mut canvas = RgbaImage::new(COVER_WIDTH, COVER_HEIGHT);
    let w = COVER_WIDTH as f32;
    let h = COVER_HEIGHT as f32;

    // 1. Signature navy backdrop with subtle ambient glow (no harsh neon).
    for y in 0..COVER_HEIGHT {
        let ny = y as f32 / h;
        for x in 0..COVER_WIDTH {
            let nx = x as f32 / w;
            let mut r = 12.0 * (1.0 - ny) + 8.0 * ny;
            let mut g = 32.0 * (1.0 - ny) + 21.0 * ny;
            let mut b = 70.0 * (1.0 - ny) + 49.0 * ny;

            // Soft blue ambient highlight top-right
            let d1 = ((nx - 0.86) * 1.4).powi(2) + (ny - 0.14).powi(2);
            let glow1 = (-d1 * 4.5).exp() * 26.0;
            r += glow1 * 0.45;
            g += glow1 * 0.85;
            b += glow1 * 1.65;

            // Subtle warm amber touch bottom-left behind brand pill
            let d2 = ((nx - 0.08) * 1.5).powi(2) + (ny - 0.90).powi(2);
            let glow2 = (-d2 * 7.0).exp() * 20.0;
            r += glow2 * 1.3;
            g += glow2 * 0.85;
            b += glow2 * 0.15;

            canvas.put_pixel(
                x,
                y,
                Rgba([
                    r.round().clamp(0.0, 255.0) as u8,
                    g.round().clamp(0.0, 255.0) as u8,
                    b.round().clamp(0.0, 255.0) as u8,
                    255,
                ]),
            );
        }
    }

    // 2. Clean window frame geometry with generous breathing room.
    let frame_x: i32 = 88;
    let frame_y: i32 = 58;
    let frame_w: i32 = COVER_WIDTH as i32 - frame_x * 2; // 1104
    let frame_h: i32 = COVER_HEIGHT as i32 - 134; // 586
    let header_h: i32 = 34;
    let radius: f32 = 20.0;

    // Soft drop shadow beneath frame
    draw_rounded_rect_alpha(
        &mut canvas,
        frame_x,
        frame_y + 12,
        frame_w,
        frame_h,
        radius + 4.0,
        [2, 8, 22],
        0.48,
    );

    // Outer frame fill (clean light window interior)
    let inner_bg = sample_edge_background(source);
    draw_rounded_rect_alpha(
        &mut canvas,
        frame_x,
        frame_y,
        frame_w,
        frame_h,
        radius,
        inner_bg,
        1.0,
    );

    // Subtle browser/app top chrome bar inside frame
    let top_bar_color = [239, 244, 252];
    draw_rounded_top_bar(
        &mut canvas,
        frame_x,
        frame_y,
        frame_w,
        header_h,
        radius,
        top_bar_color,
    );

    // Three minimal window dots
    let dot_y = frame_y + header_h / 2;
    draw_circle(&mut canvas, frame_x + 26, dot_y, 5.5, [255, 178, 32], 1.0);
    draw_circle(&mut canvas, frame_x + 46, dot_y, 5.5, [59, 130, 246], 0.9);
    draw_circle(&mut canvas, frame_x + 66, dot_y, 5.5, [148, 163, 184], 0.85);

    // 3. Place the original screenshot **intact** (exact aspect ratio, zero mirroring, zero cropping).
    let content_x = frame_x + 12;
    let content_y = frame_y + header_h + 10;
    let content_w = (frame_w - 24).max(1) as u32;
    let content_h = (frame_h - header_h - 22).max(1) as u32;

    let (sw, sh) = source.dimensions();
    if sw > 0 && sh > 0 {
        // Fit completely inside content box without stretching or cropping.
        // Cap upscaling at 1.8x so small screenshots stay sharp.
        let scale = (content_w as f64 / sw as f64)
            .min(content_h as f64 / sh as f64)
            .min(1.8);
        let tw = ((sw as f64 * scale).round() as u32).clamp(1, content_w);
        let th = ((sh as f64 * scale).round() as u32).clamp(1, content_h);
        let resized = if (tw, th) == (sw, sh) {
            source.clone()
        } else {
            imageops::resize(source, tw, th, FilterType::Lanczos3)
        };
        let off_x = content_x as u32 + (content_w - tw) / 2;
        let off_y = content_y as u32 + (content_h - th) / 2;
        for py in 0..th {
            for px in 0..tw {
                let src_px = resized.get_pixel(px, py).0;
                let a = f32::from(src_px[3]) / 255.0;
                let dst = canvas.get_pixel(off_x + px, off_y + py).0;
                let out_r = (f32::from(src_px[0]) * a + f32::from(dst[0]) * (1.0 - a)).round() as u8;
                let out_g = (f32::from(src_px[1]) * a + f32::from(dst[1]) * (1.0 - a)).round() as u8;
                let out_b = (f32::from(src_px[2]) * a + f32::from(dst[2]) * (1.0 - a)).round() as u8;
                canvas.put_pixel(off_x + px, off_y + py, Rgba([out_r, out_g, out_b, 255]));
            }
        }
    }

    // Crisp hairline border around the showcase frame
    draw_rounded_border(
        &mut canvas,
        frame_x,
        frame_y,
        frame_w,
        frame_h,
        radius,
        [102, 140, 204],
        1.5,
        0.55,
    );

    // 4. Bottom-left signature Мир OpenCart amber pill mark (matches cover-layout.js).
    draw_rounded_rect_alpha(&mut canvas, 88, 666, 44, 20, 10.0, [255, 178, 32], 1.0);
    draw_rounded_rect_alpha(&mut canvas, 144, 672, 104, 8, 4.0, [255, 255, 255], 0.36);

    // Subtle bottom-right framing accent bar
    draw_rounded_rect_alpha(&mut canvas, 1110, 672, 82, 8, 4.0, [147, 197, 253], 0.30);

    canvas
}

fn sample_edge_background(image: &RgbaImage) -> [u8; 3] {
    let (w, h) = image.dimensions();
    if w == 0 || h == 0 {
        return [255, 255, 255];
    }
    let samples = [
        (0, 0),
        (w - 1, 0),
        (0, h - 1),
        (w - 1, h - 1),
        (w / 2, 0),
        (w / 2, h - 1),
    ];
    let mut r_sum: u32 = 0;
    let mut g_sum: u32 = 0;
    let mut b_sum: u32 = 0;
    let mut count: u32 = 0;
    for (x, y) in samples {
        let p = image.get_pixel(x, y).0;
        let a = f32::from(p[3]) / 255.0;
        // Transparent edges blend onto crisp white
        r_sum += (f32::from(p[0]) * a + 255.0 * (1.0 - a)).round() as u32;
        g_sum += (f32::from(p[1]) * a + 255.0 * (1.0 - a)).round() as u32;
        b_sum += (f32::from(p[2]) * a + 255.0 * (1.0 - a)).round() as u32;
        count += 1;
    }
    [
        (r_sum / count) as u8,
        (g_sum / count) as u8,
        (b_sum / count) as u8,
    ]
}

fn rounded_rect_sdf(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let qx = (px - cx).abs() - (w * 0.5 - r);
    let qy = (py - cy).abs() - (h * 0.5 - r);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    outside + inside - r
}

fn blend_pixel(canvas: &mut RgbaImage, x: i32, y: i32, rgb: [u8; 3], alpha: f32) {
    if x < 0 || y < 0 || x >= canvas.width() as i32 || y >= canvas.height() as i32 {
        return;
    }
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.001 {
        return;
    }
    let dst = canvas.get_pixel(x as u32, y as u32).0;
    let r = (f32::from(rgb[0]) * a + f32::from(dst[0]) * (1.0 - a)).round() as u8;
    let g = (f32::from(rgb[1]) * a + f32::from(dst[1]) * (1.0 - a)).round() as u8;
    let b = (f32::from(rgb[2]) * a + f32::from(dst[2]) * (1.0 - a)).round() as u8;
    canvas.put_pixel(x as u32, y as u32, Rgba([r, g, b, 255]));
}

fn draw_rounded_rect_alpha(
    canvas: &mut RgbaImage,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    r: f32,
    rgb: [u8; 3],
    opacity: f32,
) {
    let min_x = (x - 2).max(0);
    let max_x = (x + w + 2).min(canvas.width() as i32 - 1);
    let min_y = (y - 2).max(0);
    let max_y = (y + h + 2).min(canvas.height() as i32 - 1);
    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let d = rounded_rect_sdf(px as f32 + 0.5, py as f32 + 0.5, x as f32, y as f32, w as f32, h as f32, r);
            if d <= 1.0 {
                let cov = (0.5 - d).clamp(0.0, 1.0);
                blend_pixel(canvas, px, py, rgb, cov * opacity);
            }
        }
    }
}

fn draw_rounded_top_bar(
    canvas: &mut RgbaImage,
    x: i32,
    y: i32,
    w: i32,
    bar_h: i32,
    r: f32,
    rgb: [u8; 3],
) {
    let max_y = (y + bar_h).min(canvas.height() as i32 - 1);
    for py in y.max(0)..=max_y {
        for px in x.max(0)..=(x + w).min(canvas.width() as i32 - 1) {
            let d = rounded_rect_sdf(
                px as f32 + 0.5,
                py as f32 + 0.5,
                x as f32,
                y as f32,
                w as f32,
                (bar_h + r as i32 + 4) as f32,
                r,
            );
            if d <= 1.0 {
                let cov = (0.5 - d).clamp(0.0, 1.0);
                blend_pixel(canvas, px, py, rgb, cov);
            }
        }
    }
    // Crisp separator line under top chrome bar
    let line_y = y + bar_h;
    for px in x.max(0)..(x + w).min(canvas.width() as i32) {
        blend_pixel(canvas, px, line_y, [216, 226, 240], 1.0);
    }
}

fn draw_rounded_border(
    canvas: &mut RgbaImage,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    r: f32,
    rgb: [u8; 3],
    thickness: f32,
    opacity: f32,
) {
    let min_x = (x - 2).max(0);
    let max_x = (x + w + 2).min(canvas.width() as i32 - 1);
    let min_y = (y - 2).max(0);
    let max_y = (y + h + 2).min(canvas.height() as i32 - 1);
    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let d = rounded_rect_sdf(px as f32 + 0.5, py as f32 + 0.5, x as f32, y as f32, w as f32, h as f32, r);
            if d.abs() <= thickness + 1.0 {
                let cov = (thickness * 0.5 + 0.5 - d.abs()).clamp(0.0, 1.0);
                blend_pixel(canvas, px, py, rgb, cov * opacity);
            }
        }
    }
}

fn draw_circle(canvas: &mut RgbaImage, cx: i32, cy: i32, radius: f32, rgb: [u8; 3], opacity: f32) {
    let span = radius.ceil() as i32 + 1;
    for py in (cy - span)..=(cy + span) {
        for px in (cx - span)..=(cx + span) {
            let dist = ((px - cx) as f32).hypot((py - cy) as f32) - radius;
            if dist <= 1.0 {
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                blend_pixel(canvas, px, py, rgb, cov * opacity);
            }
        }
    }
}

/// Encode a `RgbaImage` cover to PNG bytes (for downstream AVIF encoding via `media::import`).
pub fn render_branded_cover_png(input_bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
    let img = image::load_from_memory(input_bytes)?;
    let (w, h) = img.dimensions();
    anyhow::ensure!(w >= 120 && h >= 80, "Скриншот слишком маленький для обложки");
    let composed = compose_branded_cover(&img.to_rgba8());
    let mut png = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut png);
    DynamicImage::ImageRgba8(composed).write_to(&mut cursor, image::ImageFormat::Png)?;
    Ok(png)
}

fn html_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Build a concise verified lead summary without rewriting the author's original phrasing.
pub fn build_factual_summary(
    raw_summary: &str,
    builds: &[String],
    php: &[String],
    price_kopecks: Option<i64>,
    has_changelog: bool,
    faq_count: usize,
) -> String {
    let base = raw_summary.trim().trim_end_matches(['.', ' ']);
    if base.is_empty() {
        return String::new();
    }
    let lc = base.to_lowercase();
    let mut extras = Vec::new();
    if !builds.is_empty() && !lc.contains("opencart") && !lc.contains("ocstore") {
        let compat = builds.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
        extras.push(format!("совместимость: {compat}"));
    }
    if !php.is_empty() && !lc.contains("php") {
        let php_list = php.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
        extras.push(format!("PHP {php_list}"));
    }
    if has_changelog && !lc.contains("истори") && !lc.contains("обновлен") {
        extras.push("есть история версий".to_owned());
    }
    if faq_count > 0 && !lc.contains("faq") && !lc.contains("вопрос") {
        extras.push(format!("FAQ ({faq_count})"));
    }
    if price_kopecks == Some(0) && !lc.contains("бесплатн") {
        extras.push("бесплатно".to_owned());
    }
    let candidate = if extras.is_empty() {
        format!("{base}.")
    } else {
        format!("{base}. Подтверждено: {}.", extras.join(" · "))
    };
    if candidate.chars().count() <= 400 {
        candidate
    } else {
        raw_summary.trim().chars().take(400).collect()
    }
}

/// Parse the latest release label from an imported Markdown changelog (if present).
pub fn latest_changelog_version(changelog_md: &str) -> Option<String> {
    for line in changelog_md.lines().take(24) {
        let trimmed = line.trim().trim_start_matches(['#', '*', '-', ' ']).trim();
        if trimmed.is_empty() {
            continue;
        }
        for tok in trimmed.split_whitespace().take(4) {
            let clean = tok.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-');
            let num = clean.strip_prefix('v').or_else(|| clean.strip_prefix('V')).unwrap_or(clean);
            if num.len() >= 3
                && num.contains('.')
                && num.bytes().next().is_some_and(|b| b.is_ascii_digit())
                && num.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
            {
                return Some(num.to_owned());
            }
        }
    }
    None
}

/// Render an escaped, verified compatibility & facts table appended only once if absent.
/// Uses clean semantic HTML compatible with `ammonia` (`clean_editor_html`).
pub fn build_factual_specs_table_html(
    title: &str,
    builds: &[String],
    php: &[String],
    changelog_md: &str,
    price_kopecks: Option<i64>,
    test_copy: Option<bool>,
    faq_count: usize,
) -> String {
    let mut rows = Vec::new();
    if !builds.is_empty() {
        rows.push(("Сборки CMS", builds.join(", ")));
    }
    if !php.is_empty() {
        rows.push(("Версии PHP", php.join(", ")));
    }
    if let Some(ver) = latest_changelog_version(changelog_md) {
        rows.push(("Версия из истории релизов", ver));
    }
    if let Some(p) = price_kopecks {
        let label = if p == 0 {
            "Бесплатное распространение".to_owned()
        } else {
            format!("{} ₽ за лицензию", p / 100)
        };
        rows.push(("Условия получения", label));
    }
    if let Some(tc) = test_copy {
        rows.push((
            "Тестовая копия магазина",
            if tc {
                "Включена в лицензию (1 тестовый домен)".to_owned()
            } else {
                "Только основной домен".to_owned()
            },
        ));
    }
    if faq_count > 0 {
        rows.push(("Частые вопросы", format!("{faq_count} ответов во вкладке FAQ")));
    }
    if rows.is_empty() {
        return String::new();
    }
    let mut html = format!(
        "\n<section><h2>Краткая сводка и совместимость</h2><p>Фактические параметры модуля «{}» по данным импорта (проверьте перед публикацией):</p><table><tbody>",
        html_escape(title.trim())
    );
    for (k, v) in rows {
        html.push_str(&format!(
            "<tr><th>{}</th><td>{}</td></tr>",
            html_escape(k),
            html_escape(&v)
        ));
    }
    html.push_str("</tbody></table></section>");
    html
}

fn question_fingerprint(q: &str) -> String {
    let lc = q.to_lowercase();
    if lc.contains("совместим") || lc.contains("opencart") || lc.contains("ocstore") || lc.contains("верси") && lc.contains("php") {
        return "compat".into();
    }
    if lc.contains("тестов") && (lc.contains("домен") || lc.contains("копи")) {
        return "test_copy".into();
    }
    if lc.contains("обновлен") || lc.contains("истори") || lc.contains("что нового") || lc.contains("последн") {
        return "changelog".into();
    }
    if lc.contains("установ") || lc.contains("инструкц") || lc.contains("документац") || lc.contains("поддерж") {
        return "docs".into();
    }
    lc.chars()
        .filter(|c| c.is_alphanumeric())
        .take(40)
        .collect()
}

/// Build grounded, deduplicated FAQ pairs keeping ALL existing author questions first.
pub fn build_factual_faq(
    title: &str,
    builds: &[String],
    php: &[String],
    changelog_md: &str,
    is_free: bool,
    test_copy: Option<bool>,
    existing: &[(String, String)],
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::with_capacity(MAX_FAQ_PAIRS);
    let mut seen = HashSet::new();
    for (q, a) in existing {
        let qt: String = q.chars().filter(|c| !c.is_control()).collect();
        let qt = qt.trim();
        let at = a.replace('\0', "");
        let at = at.trim();
        if qt.is_empty() || at.is_empty() {
            continue;
        }
        seen.insert(question_fingerprint(qt));
        out.push((
            qt.chars().take(160).collect(),
            at.chars().take(2000).collect(),
        ));
        if out.len() >= MAX_FAQ_PAIRS {
            return out;
        }
    }
    let clean_title: String = title
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(80)
        .collect();
    let mut candidates = Vec::new();
    if !builds.is_empty() || !php.is_empty() {
        let mut parts = Vec::new();
        if !builds.is_empty() {
            parts.push(format!("сборками {}", builds.join(", ")));
        }
        if !php.is_empty() {
            parts.push(format!("PHP {}", php.join(", ")));
        }
        candidates.push((
            format!("С какими версиями OpenCart и PHP совместим «{clean_title}»?"),
            format!(
                "По данным карточки подтверждена совместимость с {}. Перед покупкой сверьте сборку и версию PHP вашего магазина во вкладке характеристик.",
                parts.join(" и ")
            ),
        ));
    }
    if let Some(ver) = latest_changelog_version(changelog_md) {
        candidates.push((
            format!("Есть ли история обновлений у «{clean_title}»?"),
            format!(
                "Да, перенесена история версий (последний обнаруженный релиз — v{ver}). Подробный список изменений доступен во вкладке «История версий»."
            ),
        ));
    }
    if let Some(tc) = test_copy {
        candidates.push((
            "Включена ли тестовая копия магазина в лицензию?".to_owned(),
            if tc {
                "Да, в лицензию входит один основной домен и один тестовый адрес для проверки обновлений перед переносом на рабочий сайт.".to_owned()
            } else {
                "Лицензия действует на один основной домен. Условия подключения тестового окружения можно уточнить у автора до покупки.".to_owned()
            },
        ));
    }
    let price_note = if is_free {
        "Модуль распространяется бесплатно."
    } else {
        "После покупки архив, ключ активации и обновления доступны в личном кабинете."
    };
    candidates.push((
        "Где найти инструкцию по установке и задать вопрос автору?".to_owned(),
        format!(
            "{price_note} Вопрос по совместимости или настройке можно отправить автору через кнопку «Написать продавцу» или создать тему на форуме с привязкой к модулю."
        ),
    ));
    for (q, a) in candidates {
        if out.len() >= MAX_FAQ_PAIRS {
            break;
        }
        let fp = question_fingerprint(&q);
        if seen.insert(fp) {
            out.push((
                q.chars().take(160).collect(),
                a.chars().take(2000).collect(),
            ));
        }
    }
    out
}

/// Hard guard against hallucinated version numbers, file paths, or URLs in AI drafts.
pub fn verify_no_invented_tokens(source: &str, draft: &str) -> Vec<String> {
    let source_lc = source.to_lowercase();
    let mut warnings = Vec::new();
    let mut seen = HashSet::new();

    for raw in draft.split(|c: char| {
        c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '[' | ']' | '"' | '\'' | '«' | '»' | '—')
    }) {
        let tok = raw.trim_matches(|c: char| matches!(c, '.' | ':' | '!' | '?'));
        if tok.is_empty() {
            continue;
        }
        let tok_lc = tok.to_lowercase();
        let suspicious_path = (tok_lc.contains('/')
            && (tok_lc.contains(".php")
                || tok_lc.contains(".xml")
                || tok_lc.contains(".twig")
                || tok_lc.starts_with("admin/")
                || tok_lc.starts_with("catalog/")
                || tok_lc.starts_with("system/")))
            || tok_lc.starts_with("http://")
            || tok_lc.starts_with("https://");
        let suspicious_version = tok_lc.len() >= 3
            && tok_lc.len() <= 12
            && tok_lc.contains('.')
            && tok_lc.bytes().next().is_some_and(|b| b.is_ascii_digit())
            && tok_lc.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        if (suspicious_path || suspicious_version)
            && !source_lc.contains(&tok_lc)
            && seen.insert(tok_lc.clone())
        {
            warnings.push(format!("Не найдено в исходных данных: «{tok}»"));
        }
    }
    warnings
}

#[derive(Debug, Deserialize)]
pub struct EnrichDraftRequest {
    pub title: String,
    pub summary: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub builds: Vec<String>,
    #[serde(default)]
    pub php: Vec<String>,
    #[serde(default)]
    pub changelog_md: String,
    #[serde(default)]
    pub is_free: bool,
    #[serde(default)]
    pub test_copy: Option<bool>,
    #[serde(default)]
    pub existing_faq: Vec<(String, String)>,
    #[serde(default = "default_true")]
    pub use_ai: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
pub struct EnrichDraftResponse {
    pub source: &'static str,
    pub suggested_summary: String,
    pub suggested_faq: Vec<(String, String)>,
    pub facts_block_html: String,
    pub fact_warnings: Vec<String>,
    pub seo_slug_hint: String,
    pub cover_alt_hint: String,
}

/// Prepare a review-only factual enrichment suggestion (deterministic first, optional fact-checked AI).
pub async fn suggest_draft_enrichment(
    state: &AppState,
    user_id: uuid::Uuid,
    req: &EnrichDraftRequest,
) -> EnrichDraftResponse {
    let base_faq = build_factual_faq(
        &req.title,
        &req.builds,
        &req.php,
        &req.changelog_md,
        req.is_free,
        req.test_copy,
        &req.existing_faq,
    );
    let base_summary = build_factual_summary(
        &req.summary,
        &req.builds,
        &req.php,
        if req.is_free { Some(0) } else { None },
        !req.changelog_md.trim().is_empty(),
        base_faq.len(),
    );
    let facts_block_html = build_factual_specs_table_html(
        &req.title,
        &req.builds,
        &req.php,
        &req.changelog_md,
        if req.is_free { Some(0) } else { None },
        req.test_copy,
        base_faq.len(),
    );
    let seo_slug_hint = seo_media_slug(&req.title, "branded-cover", 1);
    let cover_alt_hint = seo_image_alt(&req.title, "", &req.builds, "cover", 1);

    let source_corpus = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        req.title,
        req.summary,
        req.content,
        req.builds.join(" "),
        req.php.join(" "),
        req.changelog_md
    );

    if req.use_ai
        && let Ok(provider) = Provider::load(state).await
        && ai_provider::reserve(state, &provider.settings, Some(user_id), 2_000)
            .await
            .unwrap_or(false)
    {
        let stripped: String = req
            .content
            .replace('<', " <")
            .split('<')
            .map(|seg| seg.split_once('>').map_or(seg, |(_, rest)| rest))
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(3500)
            .collect();
        let prompt = json!({
            "title": req.title,
            "summary": req.summary,
            "builds": req.builds,
            "php": req.php,
            "is_free": req.is_free,
            "test_copy": req.test_copy,
            "changelog_excerpt": req.changelog_md.chars().take(800).collect::<String>(),
            "description_excerpt": stripped,
        })
        .to_string();
        let system = "Ты редактор каталога модулей OpenCart. НЕ переписывай техническую документацию и НЕ выдумывай пути файлов, версии PHP/OpenCart, настройки, функции или ссылки, которых нет во входных данных. Верни СТРОГО JSON без markdown: {\"summary\":\"краткий фактологический анонс до 360 символов\",\"faq\":[[\"Вопрос\",\"Ответ до 450 символов\"]]}. До 4 пар FAQ, только подтверждённые факты.";
        let key = format!("enrich:{user_id}:{}", uuid::Uuid::now_v7());
        if let Ok(raw) = provider.complete(&key, system, &prompt).await {
            let trimmed = raw
                .trim()
                .trim_start_matches("```json")
                .trim_start_matches("```")
                .trim_end_matches("```")
                .trim();
            if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                let ai_summary = parsed["summary"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| (20..=400).contains(&s.chars().count()))
                    .map(ToOwned::to_owned);
                let mut ai_faq = Vec::new();
                if let Some(items) = parsed["faq"].as_array() {
                    for pair in items.iter().take(4) {
                        if let Some(arr) = pair.as_array()
                            && arr.len() == 2
                            && let (Some(q), Some(a)) = (arr[0].as_str(), arr[1].as_str())
                        {
                            let qt: String = q.chars().filter(|c| !c.is_control()).collect();
                            let qt = qt.trim();
                            let at = a.replace('\0', "");
                            let at = at.trim();
                            if !qt.is_empty() && !at.is_empty() {
                                ai_faq.push((
                                    qt.chars().take(160).collect::<String>(),
                                    at.chars().take(2000).collect::<String>(),
                                ));
                            }
                        }
                    }
                }
                if ai_summary.is_some() || !ai_faq.is_empty() {
                    let mut warnings = ai_summary
                        .as_deref()
                        .map(|s| verify_no_invented_tokens(&source_corpus, s))
                        .unwrap_or_default();
                    let chosen_summary = ai_summary.unwrap_or(base_summary);
                    let mut merged_faq = req.existing_faq.clone();
                    let mut seen: HashSet<String> = merged_faq
                        .iter()
                        .map(|(q, _)| question_fingerprint(q))
                        .collect();
                    for (q, a) in ai_faq {
                        if merged_faq.len() >= MAX_FAQ_PAIRS {
                            break;
                        }
                        if seen.insert(question_fingerprint(&q)) {
                            warnings.extend(verify_no_invented_tokens(&source_corpus, &q));
                            warnings.extend(verify_no_invented_tokens(&source_corpus, &a));
                            merged_faq.push((q, a));
                        }
                    }
                    warnings.sort();
                    warnings.dedup();
                    warnings.truncate(8);
                    return EnrichDraftResponse {
                        source: "ai",
                        suggested_summary: chosen_summary,
                        suggested_faq: merged_faq,
                        facts_block_html,
                        fact_warnings: warnings,
                        seo_slug_hint,
                        cover_alt_hint,
                    };
                }
            } else {
                tracing::debug!("AI enrichment response was not valid JSON, using factual fallback");
            }
        }
    }

    EnrichDraftResponse {
        source: "factual",
        suggested_summary: base_summary,
        suggested_faq: base_faq,
        facts_block_html,
        fact_warnings: Vec::new(),
        seo_slug_hint,
        cover_alt_hint,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seo_media_slug_is_safe_ascii_and_transliterated() {
        let slug = seo_media_slug("ЮKassa Pro для OpenCart 3.x / 4.x!", "branded-cover", 1);
        assert_eq!(slug, "yukassa-pro-dlya-opencart-3-x-4-x-opencart-cover");
        assert!(is_valid_seo_slug(&slug));
        assert!(!slug.contains('/'));
        assert!(!slug.contains(".."));

        let screen = seo_media_slug("../../../etc/passwd", "screen", 2);
        assert!(is_valid_seo_slug(&screen));
        assert!(screen.ends_with("-screen-2"));
        assert!(!is_valid_seo_slug("../evil"));
        assert!(!is_valid_seo_slug("has--double"));
    }

    #[test]
    fn branded_cover_preserves_orientation_without_mirroring() {
        // Asymmetric red top-left marker, green top-right, blue bottom-left.
        let mut src = RgbaImage::from_pixel(400, 200, Rgba([255, 255, 255, 255]));
        for y in 0..100 {
            for x in 0..200 {
                src.put_pixel(x, y, Rgba([220, 40, 40, 255]));
            }
            for x in 200..400 {
                src.put_pixel(x, y, Rgba([40, 180, 70, 255]));
            }
        }
        for y in 100..200 {
            for x in 0..200 {
                src.put_pixel(x, y, Rgba([35, 90, 220, 255]));
            }
        }
        let cover = compose_branded_cover(&src);
        assert_eq!(cover.dimensions(), (COVER_WIDTH, COVER_HEIGHT));
        // Left half of the interior screenshot must remain red (not mirrored to green).
        let left_sample = cover.get_pixel(360, 240).0;
        let right_sample = cover.get_pixel(920, 240).0;
        assert!(left_sample[0] > 180 && left_sample[1] < 90, "left={left_sample:?}");
        assert!(right_sample[1] > 140 && right_sample[0] < 90, "right={right_sample:?}");
        // Bottom-left brand amber pill mark is present.
        let pill = cover.get_pixel(105, 676).0;
        assert!(pill[0] > 230 && pill[1] > 150 && pill[2] < 80, "pill={pill:?}");
    }

    #[test]
    fn factual_summary_and_table_preserve_facts_and_escape_html() {
        let summary = build_factual_summary(
            "Автоматический расчёт доставки СДЭК",
            &["ocStore 3.0".into(), "OpenCart 3.0".into()],
            &["7.4".into(), "8.1".into()],
            None,
            true,
            3,
        );
        assert!(summary.starts_with("Автоматический расчёт доставки СДЭК."));
        assert!(summary.contains("ocStore 3.0"));
        assert!(summary.contains("PHP 7.4, 8.1"));
        assert!(summary.chars().count() <= 400);

        let html = build_factual_specs_table_html(
            "Модуль <script>alert(1)</script>",
            &["OpenCart 3.0".into()],
            &["8.1".into()],
            "## v2.4.1 — исправлен расчёт",
            Some(199000),
            Some(true),
            2,
        );
        assert!(html.contains("Краткая сводка и совместимость"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("2.4.1"));
        assert!(html.contains("1990 ₽"));
    }

    #[test]
    fn factual_faq_deduplicates_and_caps_at_twelve() {
        let existing = vec![(
            "Совместим ли модуль с ocStore 3.0?".to_owned(),
            "Да, проверено на 3.0.3.7.".to_owned(),
        )];
        let faq = build_factual_faq(
            "YooKassa Pro",
            &["ocStore 3.0".into()],
            &["8.2".into()],
            "### 1.8.0 (2026-12-01)",
            false,
            Some(true),
            &existing,
        );
        assert_eq!(faq[0].0, existing[0].0);
        assert!(faq.len() <= MAX_FAQ_PAIRS);
        assert!(faq.iter().filter(|(q, _)| q.contains("совместим") || q.contains("Совместим")).count() == 1);
        assert!(faq.iter().any(|(_, a)| a.contains("v1.8.0")));
    }

    #[test]
    fn fact_checker_flags_invented_paths_and_versions() {
        let source = "Модуль работает на OpenCart 3.0.3.9 и PHP 8.1. Настройки в admin/controller/extension/payment/demo.php.";
        let draft = "Поддерживает PHP 8.4 и OpenCart 3.0.3.9. Файл admin/controller/extension/payment/fake.php и https://evil.example/doc.";
        let warnings = verify_no_invented_tokens(source, draft);
        assert!(warnings.iter().any(|w| w.contains("8.4")), "{warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("fake.php")), "{warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("evil.example")), "{warnings:?}");
        assert!(!warnings.iter().any(|w| w.contains("3.0.3.9")), "{warnings:?}");
    }
}
