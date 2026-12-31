use super::*;
use crate::ui::Album;
use smooth_compose::{glass::drive, Bitmap};
use smooth_motion::Animated;

const NAMES: [&HSTRING; 5] = [h!("dx"), h!("dy"), h!("side"), h!("corner"), h!("phase")];

impl Album {
    // 相对玻璃锚点定位，跨屏时只在本屏换算一次像素。
    fn values(self, page: Rect, (ax, ay): (f32, f32), k: f32) -> [f32; 5] {
        let r = px(self.area, k);
        [r.x - page.w * ax, r.y - page.h * ay, (self.area.w * k).ceil(), self.radius * k, self.expanded as u8 as f32]
    }
}

pub(super) struct Flight {
    host: ContainerVisual,
    image: Layer,
    art: Rc<Bitmap>,
    props: CompositionPropertySet,
    values: [Animated; 5],
    pub(super) until: Instant,
}

impl Flight {
    fn new(cx: &Cx, glass: &Glass, art: Rc<Bitmap>, from: [f32; 5], standalone: bool) -> Result<Self> {
        let c = &cx.gfx.compositor;
        let host = c.CreateContainerVisual()?;
        glass.pin(&host, 0., 0.)?;
        let props = c.CreatePropertySet()?;
        for (name, value) in NAMES.into_iter().zip(from) {
            props.InsertScalar(name, value)?;
        }
        let expr = |text: &HSTRING| -> Result<ExpressionAnimation> {
            let e = c.CreateExpressionAnimationWithExpression(text)?;
            e.SetReferenceParameter(h!("a"), &props)?;
            Ok(e)
        };
        let offset = expr(h!("Vector3(a.dx, a.dy, 0)"))?;
        let size = expr(h!("Vector2(a.side, a.side)"))?;
        let radius = expr(h!("Vector2(a.corner, a.corner)"))?;
        let geo = c.CreateRoundedRectangleGeometry()?;
        geo.StartAnimation(h!("Size"), &size)?;
        geo.StartAnimation(h!("CornerRadius"), &radius)?;
        let image = cx.gfx.layer()?;
        image.paint(104., 104., cx.scale, |p| p.image(&art, p.area(), 0., 1.))?;
        image.stretch()?;
        image.visual.SetClip(&c.CreateGeometricClipWithGeometry(&geo)?)?;
        image.visual.StartAnimation(h!("Offset"), &offset)?;
        image.visual.StartAnimation(h!("Size"), &size)?;

        let shade = cx.gfx.layer()?;
        shade.paint(114., 114., cx.scale, |p| {
            for d in [5., 3., 1.] {
                p.fill(rect(5. - d, 5. - d, 104. + 2. * d, 104. + 2. * d), 13. + d, Color::BLACK.alpha(0.07));
            }
        })?;
        shade.stretch()?;
        shade.visual.StartAnimation(h!("Offset"), &expr(h!("Vector3(a.dx - a.side * 5 / 104, a.dy - a.side * 2 / 104, 0)"))?)?;
        shade.visual.StartAnimation(h!("Size"), &expr(h!("Vector2(a.side * 114 / 104, a.side * 114 / 104)"))?)?;
        let depth = if standalone { h!("Clamp(a.phase, 0, 1)") } else { h!("Clamp(4 * a.phase * (1 - a.phase), 0, 1)") };
        shade.visual.StartAnimation(h!("Opacity"), &expr(depth)?)?;
        host.Children()?.InsertAtTop(&shade.visual)?;
        host.Children()?.InsertAtTop(&image.visual)?;
        Ok(Self { host, image, art, props, values: from.map(Animated::new), until: Instant::now() })
    }

    fn aim(&mut self, cx: &Cx, to: [f32; 5], spring: Spring) -> Result<()> {
        let now = Instant::now();
        for ((name, value), target) in NAMES.into_iter().zip(&mut self.values).zip(to) {
            if value.target() != target {
                drive(&cx.gfx.compositor, &self.props, name, value, target, Some(spring), now)?;
            }
        }
        self.until = now + Duration::from_secs_f32(spring.settle(0.0005));
        Ok(())
    }

    fn remove(self, glass: &Glass) {
        let _ = glass.content.Children().and_then(|v| v.Remove(&self.host));
    }
}

fn opacity(v: &impl Interface, props: &CompositionPropertySet, formula: &str) -> Result<()> {
    let visual: Visual = v.cast()?;
    let e = visual.Compositor()?.CreateExpressionAnimationWithExpression(&HSTRING::from(formula))?;
    e.SetReferenceParameter(h!("a"), props)?;
    visual.StartAnimation(h!("Opacity"), &e)
}

pub(super) struct Still {
    layer: Layer,
    art: Rc<Bitmap>,
    area: Rect,
}

impl Page {
    // 单独缓存胶囊和主页封面，进度刷新时只重画文字和控件。
    pub(super) fn still(&mut self, cx: &Cx) -> Result<()> {
        let want = self.out.album.zip(cx.st.cover.as_ref()).filter(|_| self.player.is_none());
        if let (Some(old), Some((album, art))) = (&self.still, want) {
            if old.area == album.area && Rc::ptr_eq(&old.art, &art.1) && !old.layer.stale() {
                return Ok(());
            }
        }
        if let Some(old) = self.still.take() {
            self.drop_part(&old.layer.visual);
        }
        if let Some((Album { area, radius, .. }, art)) = want {
            let layer = cx.gfx.layer()?;
            layer.paint(area.w, area.h, cx.scale, |p| p.image(&art.1, p.area(), radius, 1.))?;
            let r = px(area, cx.scale);
            layer.visual.SetOffset(Vector3 { X: r.x, Y: r.y, Z: 0. })?;
            self.root.Children()?.InsertAbove(&layer.visual, &self.chrome.visual)?;
            self.still = Some(Still { layer, art: art.1.clone(), area });
        }
        Ok(())
    }

    fn album(&self, anchor: (f32, f32), k: f32) -> Option<[f32; 5]> {
        Some(self.out.album?.values(self.size, anchor, k))
    }

    fn restore_album(&mut self) -> Result<()> {
        if let Some(parts) = self.bands.take() {
            self.drop_part(&parts);
            self.chrome.visual.SetIsVisible(true)?;
            if let Some(p) = &self.player {
                p.front.SetIsVisible(true)?;
            }
        }
        self.root.StopAnimation(h!("Opacity"))?;
        self.root.SetOpacity(1.)?;
        self.above.StopAnimation(h!("Opacity"))?;
        self.above.SetOpacity(1.)?;
        if let Some(still) = &self.still {
            still.layer.visual.SetIsVisible(true)?;
        }
        Ok(())
    }

    fn stage(&mut self, cx: &Cx, props: &CompositionPropertySet) -> Result<()> {
        if let Some(still) = &self.still {
            still.layer.visual.SetIsVisible(false)?;
        }
        let Some(Album { area, expanded, .. }) = self.out.album else { return Ok(()) };
        let formula = if expanded { "Clamp((a.phase - 0.12) / 0.42, 0, 1)" } else { "Clamp(1 - a.phase * 2.5, 0, 1)" };
        opacity(&self.root, props, formula)?;
        opacity(&self.above, props, formula)?;
        if !expanded || self.bands.is_some() {
            return Ok(());
        }

        // 共用一张纹理，按歌名、歌手、进度和按键的边界裁切。
        let c = &cx.gfx.compositor;
        let bands = c.CreateContainerVisual()?;
        let standalone = self.player.is_some();
        let brush = if standalone {
            let snapshot = cx.gfx.layer()?;
            let (w, h) = views::home::player_size(cx.st);
            snapshot.paint(w, h, cx.scale, |p| {
                let mut ui = Ui::new(p, cx.st, cx.ctx);
                ui.separate_album = true;
                views::home::player_chrome(&mut ui, false);
            })?;
            snapshot.brush().clone()
        } else {
            self.chrome.brush().clone()
        };
        let size = self.chrome.visual.Size()?;
        let y = |dy: f32| ((area.y + dy) * cx.scale).round();
        let cuts = [0., y(if standalone { 23. } else { 20. }), y(if standalone { 44. } else { 40. }), y(area.h - 32.), size.Y];
        for (pair, start) in cuts.windows(2).zip([0.24, 0.4, 0.56, 0.7]) {
            let part = c.CreateSpriteVisual()?;
            part.SetBrush(&brush)?;
            part.SetSize(size)?;
            part.SetClip(&c.CreateInsetClipWithInsets(0., pair[0], 0., size.Y - pair[1])?)?;
            opacity(&part, props, &format!("Clamp((a.phase - {start}) / 0.28, 0, 1)"))?;
            bands.Children()?.InsertAtTop(&part)?;
        }
        self.root.Children()?.InsertAbove(&bands, &self.chrome.visual)?;
        self.bands = Some(bands);
        self.chrome.visual.SetIsVisible(false)?;
        if let Some(p) = &self.player {
            p.front.SetIsVisible(false)?;
        }
        Ok(())
    }
}

impl Surface {
    fn travel(&mut self, cx: &Cx, other: &mut Page, floating: bool, opening: bool) -> Result<Option<Spring>> {
        let Some(spring) = cx.motion.album(opening).filter(|_| player::enabled(cx)) else { return Ok(None) };
        let Some((_, art, _)) = &cx.st.cover else { return Ok(None) };
        let anchor = self.glass.anchor();
        let Some(here) = self.page.album(anchor, cx.scale) else { return Ok(None) };
        let Some(there) = other.album(anchor, cx.scale) else { return Ok(None) };
        if here[4] == there[4] {
            return Ok(None);
        }
        let (from, to) = if floating && opening { (there, here) } else { (here, there) };
        if self.flight.is_none() {
            let standalone = self.page.player.is_some() || other.player.is_some();
            self.flight = Some(Flight::new(cx, &self.glass, art.clone(), from, standalone)?);
        } else if let Some(f) = &self.flight {
            self.glass.content.Children()?.Remove(&f.host)?;
        }
        let f = self.flight.as_mut().unwrap();
        let children = self.glass.content.Children()?;
        children.InsertAtTop(&f.host)?;
        f.aim(cx, to, spring)?;
        self.page.stage(cx, &f.props)?;
        if !floating {
            other.stage(cx, &f.props)?;
        }
        Ok(Some(spring))
    }

    pub(super) fn exchange(&mut self, cx: &Cx, next: &mut Page) -> Result<Option<Spring>> {
        let opening = self.music_source();
        let Some(spring) = self.travel(cx, next, false, opening)? else { return Ok(None) };
        for (old, _) in self.old.drain(..) {
            old.remove(&self.glass);
        }
        std::mem::swap(&mut self.page, next);
        Ok(Some(spring))
    }

    fn music_source(&self) -> bool {
        self.page.still.is_some() && self.page.out.album.is_some_and(|a| !a.expanded)
    }

    pub fn float_music(&mut self, cx: &Cx, bar: &mut Surface, opening: bool) -> Result<bool> {
        if !bar.music_source() {
            return Ok(false);
        }
        let again = self.glass.leaving();
        let Some(spring) = self.travel(cx, &mut bar.page, true, opening)? else { return Ok(false) };
        self.float_phase = Some(self.flight.as_ref().unwrap().props.clone());
        bar.link_music(self.float_phase.as_ref())?;
        let pill = bar.glass.target();
        let panel = self.shape(cx, self.rect);
        if opening {
            if !again {
                self.glass.move_to(pill, None)?;
            }
            self.glass.show()?;
        } else {
            self.glass.retire_at(self.flight.as_ref().unwrap().until);
        }
        self.glass.move_to(if opening { panel } else { pill }, Some(spring))?;
        Ok(true)
    }

    pub(super) fn finish_album(&mut self) {
        if let Some(f) = self.flight.take() {
            f.remove(&self.glass);
            let _ = self.page.restore_album();
            for (p, _) in self.old.drain(..) {
                p.remove(&self.glass);
            }
        }
    }

    pub(super) fn check_album(&mut self, cx: &Cx, resized: bool) {
        if let Some(f) = &self.flight {
            if resized || !player::enabled(cx) || f.image.stale() || !cx.st.cover.as_ref().is_some_and(|a| Rc::ptr_eq(&a.1, &f.art)) {
                self.finish_album();
            }
        }
    }

    pub fn link_music(&mut self, phase: Option<&CompositionPropertySet>) -> Result<()> {
        if !self.music_source() {
            if self.linked.take().is_some() && self.flight.is_none() {
                self.page.restore_album()?;
            }
            return Ok(());
        }
        if let Some(props) = phase {
            self.page.still.as_ref().unwrap().layer.visual.SetIsVisible(false)?;
            if self.linked.as_ref() != phase {
                opacity(&self.page.root, props, "Clamp(1 - a.phase * 2.5, 0, 1) + Clamp((a.phase - 0.78) / 0.22, 0, 1)")?;
                self.linked = Some(props.clone());
            }
        } else if self.linked.take().is_some() {
            self.page.restore_album()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::{screen, state, Easel};
    use smooth_core::config::{Animations, Edge, Island, Saving};

    #[test]
    fn album_spring_reverses_at_current_speed_and_respects_motion() {
        let motion = Motion::default();
        let open = motion.album(true).unwrap();
        let close = motion.album(false).unwrap();
        assert!((0.4..=0.48).contains(&open.settle(0.0005)));
        assert!((0.3..=0.38).contains(&close.settle(0.0005)));
        assert!(open.overshoot() < 0.015);
        assert!(Motion { reduced: true, ..motion }.album(true).is_none());
        let mut phase = Animated::new(0.);
        let now = Instant::now();
        phase.go(now, 1., Some(open));
        for (ms, target, curve) in [(65, 0., close), (135, 1., open), (205, 0., close)] {
            let at = now + Duration::from_millis(ms);
            let before = phase.at(at);
            assert!(before.1.abs() > 0.1);
            phase.go(at, target, Some(curve));
            assert_eq!(before, phase.at(at));
        }
        assert_eq!(phase.at(now + Duration::from_secs(1)), (0., 0.));
    }

    #[test]
    fn album_reuses_one_visual_between_pill_home_player_and_float() {
        let easel = Easel::new();
        let gfx = &easel.gfx;
        let lens = Lens::new(gfx).unwrap();
        let mut st = state();
        st.cfg.home.calendar = false;
        st.cfg.look.animations = Animations::On;
        st.cfg.look.saving = Saving::Never;
        st.cfg.home.media = true;
        st.track = Some(crate::state::tests::track("player.exe", true));
        let pixels = smooth_platform::image::Pixels { w: 1, h: 1, bgra: vec![255; 4] };
        st.cover = Some((pixels.into(), Bitmap::new(1, 1, vec![255; 4]), None));
        for (edge, k) in [(Edge::Top, 1.), (Edge::Bottom, 1.25), (Edge::Left, 1.5), (Edge::Right, 2.)] {
            st.cfg.bar.edge = edge;
            st.rtl = matches!(edge, Edge::Bottom | Edge::Right);
            let cx = Cx { gfx, st: &st, motion: Motion::default(), ctx: screen(1080.), scale: k, lens: &lens };
            let style = GlassStyle::new(gfx, smooth_compose::Backdrop::Solid, k, (0., 0.), edge.inward(-1.)).unwrap();
            let pill = What::Island(Island::Pill);
            let size = |w: &What| {
                let (width, height) = views::size(&st, &gfx.shared, cx.ctx, w);
                rect(37.5, 48., width, height)
            };
            let make = |w: &What| Surface::new(&cx, &style, (3200., 2400.), w, size(w), edge.anchor()).unwrap();
            let mut bar = make(&pill);
            let origin = bar.page.album(edge.anchor(), k).unwrap();
            for panel in [What::Player, What::Home] {
                bar.update(&cx, &panel, size(&panel), 0, cx.motion.panel()).unwrap();
                let pic = bar.flight.as_ref().unwrap().image.visual.clone();
                assert!(bar.page.bands.is_some());
                assert!(!bar.old[0].0.still.as_ref().unwrap().layer.visual.IsVisible().unwrap());
                assert!(!bar.page.chrome.visual.IsVisible().unwrap());
                bar.update(&cx, &panel, size(&panel), views::topic::MEDIA, cx.motion.panel()).unwrap();
                assert_eq!(pic, bar.flight.as_ref().unwrap().image.visual);
                for w in [&pill, &panel, &pill] {
                    bar.update(&cx, w, size(w), 0, cx.motion.panel()).unwrap();
                    assert_eq!(pic, bar.flight.as_ref().unwrap().image.visual);
                    assert_eq!(bar.old.len(), 1);
                }
                assert_eq!(bar.flight.as_ref().unwrap().values.map(|a| a.target()), origin);
                bar.tick(Instant::now() + Duration::from_secs(1));
                assert!(bar.flight.is_none() && bar.old.is_empty());
                assert!(bar.page.still.as_ref().unwrap().layer.visual.IsVisible().unwrap());
                let mut pop = make(&panel);
                assert!(pop.float_music(&cx, &mut bar, true).unwrap());
                let pic = pop.flight.as_ref().unwrap().image.visual.clone();
                for opening in [false, true, false] {
                    assert!(pop.float_music(&cx, &mut bar, opening).unwrap());
                    assert_eq!(pop.glass.leaving(), !opening);
                    assert_eq!(pic, pop.flight.as_ref().unwrap().image.visual);
                }
                pop.tick(Instant::now() + Duration::from_secs(1));
                assert!(!pop.glass.visible());
                bar.link_music(None).unwrap();
                assert!(bar.page.still.as_ref().unwrap().layer.visual.IsVisible().unwrap());
            }
        }
    }
}
