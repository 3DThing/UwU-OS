//! Prepared shell layers: reuse immutable render elements, not framebuffers.
//! Client surfaces never enter these caches. Smithay still receives all
//! visible layers, preserving occlusion, buffer-age damage and plane selection.
use std::rc::Rc;

use smithay::{
    backend::renderer::{
        element::{
            Element, Id, Kind, RenderElement, UnderlyingStorage, texture::TextureRenderElement,
        },
        gles::{GlesError, GlesFrame, GlesRenderer, GlesTexture},
        utils::{CommitCounter, DamageSet, OpaqueRegions},
    },
    utils::{Buffer, Physical, Point, Rectangle, Scale, Size, Transform},
};

use super::SceneElement;
use crate::shell::{Action, tray::Item};

type Texture = TextureRenderElement<GlesTexture>;

// TextureRenderElement itself is not Clone in Smithay 0.7. Share only the
// immutable descriptor, forwarding every Element/RenderElement property.
#[derive(Clone, Debug)]
pub(in crate::backend) struct SharedTexture(Rc<Texture>);

impl Element for SharedTexture {
    fn id(&self) -> &Id {
        Element::id(self.0.as_ref())
    }
    fn current_commit(&self) -> CommitCounter {
        Element::current_commit(self.0.as_ref())
    }
    fn location(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        Element::location(self.0.as_ref(), scale)
    }
    fn src(&self) -> Rectangle<f64, Buffer> {
        Element::src(self.0.as_ref())
    }
    fn transform(&self) -> Transform {
        Element::transform(self.0.as_ref())
    }
    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        Element::geometry(self.0.as_ref(), scale)
    }
    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        Element::damage_since(self.0.as_ref(), scale, commit)
    }
    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        Element::opaque_regions(self.0.as_ref(), scale)
    }
    fn alpha(&self) -> f32 {
        Element::alpha(self.0.as_ref())
    }
    fn kind(&self) -> Kind {
        Element::kind(self.0.as_ref())
    }
}

impl RenderElement<GlesRenderer> for SharedTexture {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        RenderElement::<GlesRenderer>::draw(
            self.0.as_ref(),
            frame,
            src,
            dst,
            damage,
            opaque_regions,
        )
    }

    fn underlying_storage(&self, renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        RenderElement::<GlesRenderer>::underlying_storage(self.0.as_ref(), renderer)
    }
}

// One bounded descriptor cache per independent layer. The cap is on
// metadata, not on the number of items which can be displayed.
const MAX_ELEMENTS: usize = 512;

struct Layer<K> {
    key: Option<K>,
    elements: Vec<SharedTexture>,
}

impl<K> Default for Layer<K> {
    fn default() -> Self {
        Self {
            key: None,
            elements: Vec::new(),
        }
    }
}

impl<K: Eq> Layer<K> {
    fn clear(&mut self) {
        self.key = None;
        self.elements.clear();
    }

    fn append<I: IntoIterator<Item = Texture>>(
        &mut self,
        key: Option<K>,
        scene: &mut Vec<SceneElement>,
        build: impl FnOnce() -> I,
    ) {
        let Some(key) = key else {
            self.clear();
            scene.extend(build().into_iter().map(SceneElement::Shell));
            return;
        };
        if self.key.as_ref() != Some(&key) {
            self.clear();
            let mut source = build().into_iter();
            // Don't retain an unbounded cache for pathological desktops.
            for texture in source.by_ref().take(MAX_ELEMENTS) {
                self.elements.push(SharedTexture(Rc::new(texture)));
            }
            if let Some(extra) = source.next() {
                scene.extend(self.elements.drain(..).map(SceneElement::CachedShell));
                scene.push(SceneElement::Shell(extra));
                scene.extend(source.map(SceneElement::Shell));
                self.clear();
                return;
            }
            self.key = Some(key);
        }
        scene.extend(self.elements.iter().cloned().map(SceneElement::CachedShell));
    }
}

type Extent = Size<i32, Physical>;
type Hover = Option<Action>;
type PanelKey = (
    Extent,
    u64,
    ((u32, u32, u32, u32), Option<u64>),
    usize,
    Option<Item>,
    Hover,
    Hover,
);
type IndicatorKey = (Extent, u64, (u64, usize), Hover, Hover);
type TrayKey = (Extent, u64, u64, Item, Option<usize>, Hover, Hover);
type MenuKey = (Extent, u64, Hover, Hover, Hover);

#[derive(Default)]
pub(super) struct Layers {
    panel: Layer<PanelKey>,
    indicators: Layer<IndicatorKey>,
    tray: Layer<TrayKey>,
    menu: Layer<MenuKey>,
    dock: Layer<(Extent, u64)>,
    desktop: Layer<(Extent, u64, usize)>,
}

impl Layers {
    pub fn foreground(
        &mut self,
        textures: &crate::shell::ShellTextures,
        shell: &crate::shell::Shell,
        size: Extent,
        scene: &mut Vec<SceneElement>,
    ) {
        let menu = &shell.menu;
        let marker = |action: Hover| action.filter(|a| matches!(a, Action::TrayToggle(_)));
        let indicator = |action: Hover| {
            action.filter(|a| matches!(a, Action::Indicator(_) | Action::IndicatorPage))
        };
        let tray_action = |action: Hover| {
            action.filter(|a| {
                matches!(
                    a,
                    Action::TrayRow(_) | Action::TrayMonth(_) | Action::TrayScroll(_)
                )
            })
        };
        // Preserve the exact old front-to-back order of the scene.
        if let Some(item) = shell.tray.open {
            self.tray.append(
                Some((
                    size,
                    textures.panel.layout.visibility_revision(),
                    shell.tray.revision,
                    item,
                    shell.tray.focused,
                    tray_action(menu.hovered),
                    tray_action(menu.pressed),
                )),
                scene,
                || textures.tray_elements(shell, size),
            );
        } else {
            self.tray.clear();
        }
        let visibility = textures.panel.layout.visibility_revision();
        self.indicators.append(
            Some((
                size,
                visibility,
                shell.indicators.render_key(),
                indicator(menu.hovered),
                indicator(menu.pressed),
            )),
            scene,
            || textures.indicator_elements(shell, size),
        );
        self.panel.append(
            Some((
                size,
                visibility,
                textures.panel.render_key(),
                menu.button_state(shell.open),
                shell.tray.open,
                marker(menu.hovered),
                marker(menu.pressed),
            )),
            scene,
            || textures.panel_elements(shell),
        );
        if shell.open {
            self.menu.append(
                Some((
                    size,
                    textures.menu.render_revision(),
                    menu.hovered,
                    menu.pressed,
                    menu.focused,
                )),
                scene,
                || textures.menu_elements(shell, size),
            );
        } else {
            self.menu.clear();
        }
        self.dock.append(
            shell
                .dock
                .quiet_bar_revision()
                .map(|revision| (size, revision)),
            scene,
            || textures.dock.elements(&shell.dock, size),
        );
    }

    pub fn background(
        &mut self,
        textures: &mut crate::shell::ShellTextures,
        renderer: &mut GlesRenderer,
        shell: &crate::shell::Shell,
        size: Extent,
        primary: bool,
        scene: &mut Vec<SceneElement>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if primary {
            scene.extend(
                textures
                    .dock
                    .desktop_band_elements(&shell.dock)
                    .map(SceneElement::Shell),
            );
            self.desktop.append(
                shell
                    .dock
                    .quiet_desktop_revision()
                    .map(|(revision, page)| (size, revision, page)),
                scene,
                || textures.dock.desktop_elements(&shell.dock, size),
            );
        }
        scene.push(SceneElement::Shell(textures.wallpaper(renderer, size)?));
        Ok(())
    }

    pub fn hide_foreground(&mut self) {
        self.panel.clear();
        self.indicators.clear();
        self.tray.clear();
        self.menu.clear();
        self.dock.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn unrelated_layer_changes_do_not_rebuild_unchanged_layer() {
        let builds = Cell::new(0);
        let mut a = Layer::default();
        let mut b = Layer::default();
        let mut scene = Vec::new();
        let build = || {
            builds.set(builds.get() + 1);
            std::iter::empty::<Texture>()
        };
        a.append(Some(1), &mut scene, build);
        b.append(Some(1), &mut scene, build);
        a.append(Some(1), &mut scene, build);
        b.append(Some(2), &mut scene, build);
        assert_eq!(builds.get(), 3);
        a.append(None, &mut scene, build);
        a.append(Some(1), &mut scene, build);
        assert_eq!(builds.get(), 5);
    }
}
