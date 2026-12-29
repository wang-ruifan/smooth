//! 用网易云进度条校准播放时间，隐藏时沿用上次读数。
use windows::core::BOOL;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[link(name = "user32")]
extern "system" {
    fn PrintWindow(hwnd: HWND, dc: HDC, flags: u32) -> BOOL;
}

type Pixel = [u8; 4];

fn distance(a: Pixel, b: Pixel) -> u8 {
    (0..3).map(|i| a[i].abs_diff(b[i])).max().unwrap_or_default()
}

/// 跳过白色的试听标记，确认分界两侧都有连续色块。
fn boundary(line: &[Pixel]) -> Option<usize> {
    let mut best = (35, 0);
    for x in 12..line.len().saturating_sub(12) {
        let contrast = distance(line[x - 1], line[x]);
        if contrast > best.0 && distance(line[x - 1], line[x - 11]) < 16 && distance(line[x], line[x + 10]) < 16 {
            best = (contrast, x);
        }
    }
    (best.1 > 0).then_some(best.1)
}

fn position(rows: &[Pixel], width: usize) -> Option<f64> {
    let mut edges: Vec<_> = rows.chunks_exact(width).filter_map(boundary).collect();
    edges.sort_unstable();
    let x = edges.windows(2).find(|pair| pair[1] - pair[0] <= 1)?[0];
    Some(x as f64 / width as f64)
}

/// 只读取播放条附近的像素，不读取桌面或遮挡窗口。
pub(super) fn read(h: HWND, width: i32, height: i32, y: i32) -> Option<f64> {
    if !(400..=8192).contains(&width) || !(300..=4320).contains(&height) || width * height > 16_000_000 || !(6..height - 6).contains(&y) {
        return None;
    }
    unsafe {
        if IsIconic(h).as_bool() || !IsWindowVisible(h).as_bool() || IsHungAppWindow(h).as_bool() {
            return None;
        }
        let dc = GetDC(Some(h));
        if dc.is_invalid() {
            return None;
        }
        let mem = CreateCompatibleDC(Some(dc));
        let bitmap = CreateCompatibleBitmap(dc, width, height);
        let mut rows = vec![[0u8; 4]; width as usize * 6];
        let mut ok = false;
        if !mem.is_invalid() && !bitmap.is_invalid() {
            let prev = SelectObject(mem, bitmap.into());
            let printed = PrintWindow(h, mem, 1 | PW_RENDERFULLCONTENT).as_bool();
            let _ = SelectObject(mem, prev);
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: width, biHeight: height, biPlanes: 1, biBitCount: 32, ..Default::default() },
                ..Default::default()
            };
            ok = printed && GetDIBits(dc, bitmap, (height - y - 3) as u32, 6, Some(rows.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS) == 6;
        }
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(mem);
        ReleaseDC(Some(h), dc);
        ok.then(|| position(&rows, width as usize)).flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn progress_ignores_markers_and_needs_two_matching_rows() {
        let mut row = [[38, 40, 40, 255]; 1000];
        row[..450].fill([92, 145, 180, 255]);
        row[120..124].fill([255; 4]);
        assert_eq!(position(&row.repeat(3), 1000), Some(0.45));
        assert_eq!(position(&row, 1000), None);
        row[450..].fill([92, 145, 180, 255]);
        assert_eq!(position(&row.repeat(3), 1000), None);
    }
}
