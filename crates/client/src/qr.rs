use qrcode::{Color, QrCode};

/// Render a URL or room code into a crisp inline SVG QR code in 100% pure Rust.
pub fn render_qr_svg(data: &str) -> String {
    let Ok(code) = QrCode::new(data.as_bytes()) else {
        return String::from("<p>Unable to generate QR code.</p>");
    };

    let width = code.width();
    let quiet = 4usize;
    let total = width + quiet * 2;
    let mut path = String::with_capacity(width * width * 6);

    for y in 0..width {
        for x in 0..width {
            if code[(x, y)] == Color::Dark {
                let px = x + quiet;
                let py = y + quiet;
                path.push_str(&format!("M{px},{py}h1v1h-1z"));
            }
        }
    }

    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {total} {total}\" shape-rendering=\"crispEdges\" role=\"img\" aria-label=\"QR code to join room\"><rect width=\"{total}\" height=\"{total}\" fill=\"#ffffff\"/><path d=\"{path}\" fill=\"#111113\"/></svg>"
    )
}
