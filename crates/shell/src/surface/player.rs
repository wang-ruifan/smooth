use super::*;
use crate::views::{bar::music_color, home};
use smooth_compose::glass::ease;
use smooth_compose::Bitmap;

pub(super) fn enabled(cx: &Cx) -> bool {
    cx.st.moves() && !cx.st.saving() && cx.st.pal.edge.is_none() && !cx.motion.reduced && cx.st.track.is_some()
}

pub(super) struct Player {
    mask: Layer,
    brush: CompositionColorBrush,
    tint: Color,
    pub(super) front: ContainerVisual,
    cover: Layer,
    art: Option<Rc<Bitmap>>,
    caption: Layer,
    song: (String, String, String),
    changed: Instant,
    layout: (f32, bool, Rect, Rect),
}

impl Page {
    pub(super) fn player_layers(&mut self, cx: &Cx, at: Rect, parts: Option<(Rect, Rect)>) -> Result<()> {
        let k = cx.scale;
        let layout = parts.map(|(cover, caption)| (k, cx.st.rtl, cover, caption));
        if self.player.as_ref().is_some_and(|p| layout.is_none() || p.layout.0 != k || p.layout.1 != cx.st.rtl || p.mask.stale()) {
            let old = self.player.take().unwrap();
            self.drop_part(&old.mask.visual);
            self.drop_part(&old.front);
            self.gone.retain(|(host, _, _)| host != &old.front);
        }
        let Some(layout) = layout else { return Ok(()) };
        let Some(t) = &cx.st.track else { return Ok(()) };
        let c = &cx.gfx.compositor;
        let tint = music_color(cx.st);
        let art = cx.st.cover.as_ref().map(|v| v.1.clone()).or_else(|| cx.st.app_icon(&t.app));
        let song = || (t.app.clone(), t.title.clone(), t.artist.clone());
        let (time, text_time) = cx.motion.track_change();
        let paint_mask = |mask: &Layer| mask.paint(at.w, at.h, k, |p| home::player_gradient(&Ui::new(p, cx.st, cx.ctx), Color::WHITE));
        let paint = |r: Rect, cover: bool| -> Result<Layer> {
            let layer = cx.gfx.layer()?;
            layer.paint(r.w, r.h, k, |p| {
                let area = p.area();
                let ui = Ui::new(p, cx.st, cx.ctx);
                if cover {
                    home::player_cover(&ui, area);
                } else {
                    home::player_caption(&ui, area, true);
                }
            })?;
            let pos = px(if cx.st.rtl { r.mirror(at.w) } else { r }, k);
            layer.visual.SetOffset(Vector3 { X: pos.x, Y: pos.y, Z: 0. })?;
            layer.visual.SetCenterPoint(Vector3 { X: pos.w / 2., Y: pos.h / 2., Z: 0. })?;
            Ok(layer)
        };
        let Some(p) = &mut self.player else {
            // 固定渐变透明度，只让合成器改变底色。
            let mask = cx.gfx.layer()?;
            paint_mask(&mask)?;
            let brush = c.CreateColorBrushWithColor(ui_color(tint))?;
            let gradient = c.CreateMaskBrush()?;
            gradient.SetMask(mask.brush())?;
            gradient.SetSource(&brush)?;
            mask.visual.SetBrush(&gradient)?;
            let front = c.CreateContainerVisual()?;
            let cover = paint(layout.2, true)?;
            let caption = paint(layout.3, false)?;
            front.Children()?.InsertAtTop(&cover.visual)?;
            front.Children()?.InsertAtTop(&caption.visual)?;
            self.root.Children()?.InsertAtBottom(&mask.visual)?;
            self.root.Children()?.InsertAbove(&front, &self.chrome.visual)?;
            self.player = Some(Player { mask, brush, tint, front, cover, art, caption, song: song(), changed: Instant::now(), layout });
            return Ok(());
        };
        let size = p.mask.visual.Size()?;
        if size.X != (at.w * k).ceil() || size.Y != (at.h * k).ceil() {
            paint_mask(&p.mask)?;
        }
        if p.tint != tint {
            let a = c.CreateColorKeyFrameAnimation()?;
            a.InsertKeyFrameWithEasingFunction(1., ui_color(tint), &ease(c)?)?;
            a.SetDuration(span(time))?;
            p.brush.StartAnimation(h!("Color"), &a)?;
            p.tint = tint;
        }

        let changed = (&p.song.0, &p.song.1, &p.song.2) != (&t.app, &t.title, &t.artist);
        let previous = cx.st.previous_requested.is_some_and(|when| when >= p.changed && when.elapsed() < Duration::from_secs(3));
        let dy = if previous { -6. * k } else { 6. * k };
        let kids = p.front.Children()?;
        // 从当前透明度和变换接续退场，已退场的图层只等待回收。
        let mut replace = |slot: &mut Layer, r: Rect, cover: bool, animate: bool| -> Result<()> {
            let next = paint(r, cover)?;
            let old = &slot.visual;
            let new = &next.visual;
            if animate {
                let duration = if cover { time } else { text_time };
                fade(old, None, 0., duration, Duration::ZERO)?;
                fade(new, Some(0.), 1., duration, Duration::ZERO)?;
                if cover {
                    zoom(old, None, 0.96, time)?;
                    zoom(new, Some(1.04), 1., time)?;
                } else {
                    let y = px(r, k).y;
                    let slide = |v: &SpriteVisual, from: Option<f32>, to: f32| -> Result<()> {
                        let a = c.CreateScalarKeyFrameAnimation()?;
                        if let Some(start) = from {
                            a.InsertKeyFrame(0., start)?;
                        }
                        a.InsertKeyFrameWithEasingFunction(1., to, &ease(c)?)?;
                        a.SetDuration(span(text_time))?;
                        v.StartAnimation(h!("Offset.Y"), &a)
                    };
                    slide(old, None, y - dy)?;
                    slide(new, Some(y + dy), y)?;
                }
                self.gone.push((p.front.clone(), old.cast()?, Instant::now() + duration));
            } else {
                kids.Remove(old)?;
            }
            kids.InsertAtTop(new)?;
            *slot = next;
            Ok(())
        };
        let same_art = match (&p.art, &art) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => p.song.0 == t.app,
            _ => false,
        };
        if !same_art || p.layout.2 != layout.2 {
            replace(&mut p.cover, layout.2, true, !same_art)?;
            p.art = art;
        }
        if changed || p.layout.3 != layout.3 {
            replace(&mut p.caption, layout.3, false, changed)?;
            if changed {
                p.song = song();
                p.changed = Instant::now();
            }
        }
        p.layout = layout;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::{screen, state, Easel};
    use smooth_core::config::{Animations, Saving};

    #[test]
    fn player_retargets_rapid_tracks_and_late_art_without_replaying_text() {
        let easel = Easel::new();
        let gfx = &easel.gfx;
        let lens = Lens::new(gfx).unwrap();
        let mut st = state();
        st.cfg.look.animations = Animations::On;
        st.cfg.look.saving = Saving::Never;
        st.track = Some(crate::state::tests::track("player.exe", true));
        let glass = Glass::new(gfx, (640., 900.)).unwrap();
        let context = |st| Cx { gfx, st, motion: Motion::default(), ctx: screen(1080.), scale: 1.25, lens: &lens };
        let mut page = Page::new(&context(&st), &glass).unwrap();
        let draw = |page: &mut Page, st: &State| {
            let (w, h) = home::player_size(st);
            let cx = Cx { gfx, st, motion: Motion::default(), ctx: screen(1080.), scale: 1.25, lens: &lens };
            page.paint(&cx, &glass, &What::Player, rect(0., 0., w, h), false).unwrap();
        };
        let set_art = |st: &mut State, tint| {
            let pixels = smooth_platform::image::Pixels { w: 1, h: 1, bgra: vec![255; 4] };
            st.cover = Some((pixels.into(), Bitmap::new(1, 1, vec![255; 4]), Some(tint)));
        };
        st.cfg.look.album_colour = true;
        set_art(&mut st, Color::BLACK);
        draw(&mut page, &st);
        let p = page.player.as_ref().unwrap();
        let brush = p.brush.clone();
        let first = p.cover.visual.clone();
        assert!(page.gone.is_empty());
        st.track.as_mut().unwrap().title = "B".into();
        st.cover = None;
        draw(&mut page, &st);
        let placeholder = page.player.as_ref().unwrap().cover.visual.clone();
        assert_ne!(first, placeholder);
        assert_eq!(page.gone.len(), 2);
        st.previous_requested = Some(Instant::now());
        st.track.as_mut().unwrap().title = "C".into();
        draw(&mut page, &st);
        let p = page.player.as_ref().unwrap();
        assert_eq!(p.cover.visual, placeholder);
        let text = p.caption.visual.clone();
        set_art(&mut st, Color::WHITE);
        draw(&mut page, &st);
        st.track.as_mut().unwrap().position = 42.;
        draw(&mut page, &st);
        let p = page.player.as_ref().unwrap();
        assert_eq!(p.caption.visual, text);
        assert_eq!(p.brush, brush);
        assert_eq!(p.tint, Color::WHITE);
        assert_ne!(p.cover.visual, placeholder);
        assert_eq!(page.gone.len(), 4);
        let latest = p.cover.visual.clone();
        assert!(page.tick(Instant::now() + Duration::from_secs(2)).is_none());
        let p = page.player.as_ref().unwrap();
        assert_eq!(p.front.Children().unwrap().Count().unwrap(), 2);
        assert_eq!(p.cover.visual, latest);
        for mode in 0..3 {
            st.cfg.look.saving = Saving::Never;
            st.cfg.look.animations = Animations::On;
            draw(&mut page, &st);
            assert!(page.player.is_some());
            match mode {
                0 => st.cfg.look.saving = Saving::Always,
                1 => st.cfg.look.animations = Animations::Off,
                _ => st.pal.edge = Some(Color::WHITE),
            }
            draw(&mut page, &st);
            assert!(page.player.is_none());
        }
    }
}
