use super::*;

/// `WebKit`'s PDF viewer as the zoom meets it, in its own terms (`UnifiedPDFPlugin.mm`): the layout is as wide as the view
/// of the load, the scale is of that layout, and `pageZoom` is the scale over that of the paper.
struct Viewer {
    pages: Vec<Size>,
    view: View,
    layout: f64,
    scale: f64,
    page_zoom: f64,
    locked: bool,
}

const SCREEN: f64 = 110.0;

fn view(width: f64, height: f64) -> View {
    View {
        size: (width, height),
        points_per_inch: SCREEN,
    }
}

impl Viewer {
    fn load(pages: &[Size], view: View) -> Self {
        let mut viewer = Self {
            pages: pages.to_vec(),
            view,
            layout: 0.0,
            scale: 1.0,
            page_zoom: 1.0,
            locked: false,
        };
        viewer.choose();
        viewer
    }

    /// The viewer asks for the password of a file with `pages`.
    fn load_locked(pages: &[Size], view: View) -> Self {
        let mut viewer = Self::load(pages, view);
        viewer.set(1.0);
        viewer.locked = true;
        viewer
    }

    fn paper(&self) -> f64 {
        self.pages[0].0 * self.view.points_per_inch / 72.0 / self.view.size.0
    }

    fn unit(&self) -> f64 {
        self.paper().max(1.0) / self.paper()
    }

    /// The viewer's own scale of a file it opens.
    fn choose(&mut self) {
        let (width, height) = self.view.size;
        let widest = self.pages.iter().map(|page| page.0).fold(0.0, f64::max) + 32.0;
        let tall = self.pages.iter().map(|page| page.1 + 16.0).sum::<f64>() + 20.0;
        let whole = (height * widest / tall).min(width) / width;
        self.layout = width / widest;
        self.scale = self.paper().max(whole).min(1.0);
        self.page_zoom = self.scale * self.unit();
    }

    fn set(&mut self, page_zoom: f64) {
        self.page_zoom = page_zoom;
        self.scale = page_zoom / self.unit();
    }

    /// The width of the first page on the screen.
    fn page(&self) -> f64 {
        self.pages[0].0 * self.layout * self.scale
    }
}

fn go(zoom: &mut PdfZoom, viewer: &mut Viewer, step: Step) {
    match step {
        Step::Nothing => {}
        Step::Set(page_zoom) => viewer.set(page_zoom),
        Step::Ask(number) => {
            let page = Page(viewer.view.size, viewer.locked);
            let step = zoom.answered(number, Some(page), viewer.page_zoom, viewer.view);
            assert!(!matches!(step, Step::Ask(_)));
            go(zoom, viewer, step);
        }
    }
}

fn turns(zoom: &mut PdfZoom, viewer: &mut Viewer) {
    for _ in 0..4 {
        let step = zoom.look(viewer.page_zoom, viewer.view.size);
        go(zoom, viewer, step);
    }
}

/// The viewer chooses no scale after this.
fn settle(zoom: &mut PdfZoom, viewer: &mut Viewer) {
    for _ in 0..PATIENCE {
        turns(zoom, viewer);
    }
}

fn set_zoom(zoom: &mut PdfZoom, viewer: &mut Viewer, to: f64) {
    let step = zoom.zoom(to);
    go(zoom, viewer, step);
}

/// A page at `app_zoom` whose load of `file` shows in `viewer`.
fn opened(app_zoom: f64, file: File, viewer: &mut Viewer) -> PdfZoom {
    let mut zoom = PdfZoom::new(app_zoom);
    zoom.will_load(file);
    zoom.committed();
    zoom.loaded();
    turns(&mut zoom, viewer);
    zoom
}

#[track_caller]
fn assert_near(got: f64, want: f64) {
    assert!((got - want).abs() < want * 0.001, "{got}, want {want}");
}

const SLIDE: &[Size] = &[(960.0, 540.0)];
const SMALL: &[Size] = &[(300.0, 400.0)];
const PAPER: &[Size] = &[(612.0, 792.0); 12];
const MIXED: &[Size] = &[(300.0, 300.0), (600.0, 400.0)];

#[test]
fn a_zoom_scales_the_first_view_and_the_reset_gives_it_back() {
    for pages in [SLIDE, SMALL, PAPER, MIXED] {
        for at in [view(500.0, 700.0), view(1600.0, 900.0)] {
            let mut viewer = Viewer::load(pages, at);
            let first = viewer.page();
            let mut zoom = opened(1.0, File::of(pages), &mut viewer);
            assert_near(viewer.page(), first);
            for to in [1.1, 2.0, 0.5, 1.0] {
                set_zoom(&mut zoom, &mut viewer, to);
                turns(&mut zoom, &mut viewer);
                assert_near(viewer.page(), first * to);
            }
        }
    }
}

#[test]
fn a_load_shows_the_zoom_that_is_set() {
    for pages in [SLIDE, SMALL, PAPER, MIXED] {
        let mut viewer = Viewer::load(pages, view(1600.0, 900.0));
        let first = viewer.page();
        opened(2.0, File::of(pages), &mut viewer);
        assert_near(viewer.page(), first * 2.0);
    }
}

#[test]
fn a_resize_gives_the_document_the_size_of_a_load_there() {
    for pages in [SLIDE, SMALL, PAPER, MIXED] {
        for app_zoom in [1.0, 1.5] {
            let mut viewer = Viewer::load(pages, view(1600.0, 900.0));
            let mut zoom = opened(app_zoom, File::of(pages), &mut viewer);
            for at in [view(500.0, 900.0), view(1600.0, 300.0), view(1000.0, 700.0)] {
                viewer.view = at;
                turns(&mut zoom, &mut viewer);
                let first = Viewer::load(pages, at).page();
                assert_near(viewer.page(), first * app_zoom);
                set_zoom(&mut zoom, &mut viewer, 1.0);
                assert_near(viewer.page(), first);
                set_zoom(&mut zoom, &mut viewer, app_zoom);
            }
        }
    }
}

#[test]
fn a_moving_edge_and_an_old_layout_set_no_scale() {
    let mut viewer = Viewer::load(SMALL, view(900.0, 700.0));
    let mut zoom = opened(1.0, File::of(SMALL), &mut viewer);
    for height in [600.0, 500.0, 400.0] {
        assert_eq!(zoom.look(viewer.page_zoom, (900.0, height)), Step::Nothing);
    }
    let Step::Ask(number) = zoom.look(viewer.page_zoom, (900.0, 400.0)) else {
        panic!("a view at rest in a new size is asked for its layout");
    };
    let at = view(900.0, 400.0);
    assert_eq!(
        zoom.look(viewer.page_zoom, at.size),
        Step::Nothing,
        "one question at a time"
    );
    assert_eq!(
        zoom.answered(number, Some(Page((900.0, 500.0), false)), viewer.page_zoom, at),
        Step::Nothing
    );
    viewer.view = at;
    turns(&mut zoom, &mut viewer);
    assert_near(viewer.page(), Viewer::load(SMALL, at).page());
}

/// A new zoom makes an open question out of date: its answer tells the scale from before.
#[test]
fn an_answer_from_before_a_zoom_is_dropped() {
    let mut viewer = Viewer::load(SMALL, view(900.0, 700.0));
    let mut zoom = opened(1.0, File::of(SMALL), &mut viewer);
    let before = viewer.page_zoom;
    viewer.set(before * 3.0);
    let Step::Ask(number) = zoom.look(viewer.page_zoom, viewer.view.size) else {
        panic!("another scale is asked about");
    };
    set_zoom(&mut zoom, &mut viewer, 1.1);
    assert_eq!(
        zoom.answered(number, Some(Page(viewer.view.size, false)), before * 3.0, viewer.view),
        Step::Nothing
    );
    turns(&mut zoom, &mut viewer);
    assert_near(viewer.page_zoom, before * 1.1);
}

#[test]
fn the_users_own_scale_stays_until_the_next_zoom() {
    let mut viewer = Viewer::load(SMALL, view(900.0, 700.0));
    let first = viewer.page();
    let mut zoom = opened(1.0, File::of(SMALL), &mut viewer);
    viewer.set(viewer.page_zoom * 2.7);
    turns(&mut zoom, &mut viewer);
    viewer.view = view(900.0, 500.0);
    turns(&mut zoom, &mut viewer);
    assert_near(viewer.page(), first * 2.7);
    set_zoom(&mut zoom, &mut viewer, 1.1);
    assert_near(viewer.page(), Viewer::load(SMALL, viewer.view).page() * 1.1);
}

/// The user can choose the scale of the first view too, with Actual Size in the menu of the viewer.
#[test]
fn the_users_own_scale_stays_also_when_it_is_the_first_views() {
    for pages in [SLIDE, SMALL, PAPER, MIXED] {
        let mut viewer = Viewer::load(pages, view(1600.0, 900.0));
        let first = viewer.page();
        let mut zoom = opened(1.5, File::of(pages), &mut viewer);
        settle(&mut zoom, &mut viewer);
        viewer.choose();
        turns(&mut zoom, &mut viewer);
        assert_near(viewer.page(), first);
        set_zoom(&mut zoom, &mut viewer, 1.1);
        assert_near(viewer.page(), first * 1.1);
    }
}

/// The viewer opens the file a moment after the load, and its scale then replaces a zoom set before.
#[test]
fn a_file_opened_after_the_load_gets_the_zoom() {
    for pages in [SMALL, PAPER] {
        let mut viewer = Viewer::load(pages, view(900.0, 700.0));
        let first = viewer.page();
        viewer.set(1.0);
        let mut zoom = opened(2.0, File::of(pages), &mut viewer);
        viewer.choose();
        turns(&mut zoom, &mut viewer);
        assert_near(viewer.page(), first * 2.0);
    }
}

/// The viewer chooses its scale a moment after the password opens the file.
#[test]
fn a_file_opened_by_its_password_gets_the_zoom() {
    assert_eq!(File::of(&[]), File::Unreadable);
    for pages in [SMALL, PAPER] {
        for app_zoom in [1.0, 2.0] {
            let mut viewer = Viewer::load_locked(pages, view(900.0, 700.0));
            let mut zoom = opened(app_zoom, File::Unreadable, &mut viewer);
            settle(&mut zoom, &mut viewer);
            viewer.locked = false;
            turns(&mut zoom, &mut viewer);
            viewer.choose();
            let first = viewer.page();
            settle(&mut zoom, &mut viewer);
            assert_near(viewer.page(), first * app_zoom);
            viewer.set(viewer.page_zoom * 1.3);
            turns(&mut zoom, &mut viewer);
            assert_near(viewer.page(), first * app_zoom * 1.3);
            for to in [1.5, 1.0] {
                set_zoom(&mut zoom, &mut viewer, to);
                turns(&mut zoom, &mut viewer);
                assert_near(viewer.page(), first * to);
            }
        }
    }
}

/// A viewer that does not choose its scale as computed: its own first scale counts.
#[test]
fn another_first_scale_is_the_first_view_too() {
    for file in [File::of(SMALL), File::Unreadable] {
        let mut viewer = Viewer::load(SMALL, view(900.0, 700.0));
        viewer.set(1.7);
        let mut zoom = opened(2.0, file, &mut viewer);
        settle(&mut zoom, &mut viewer);
        assert_near(viewer.page_zoom, 3.4);
    }
}

#[test]
fn nothing_is_set_before_a_load_ends() {
    let mut zoom = PdfZoom::new(2.0);
    assert_eq!(zoom.zoom(1.5), Step::Nothing);
    zoom.will_load(File::of(SMALL));
    zoom.committed();
    assert_eq!(zoom.look(1.0, (900.0, 700.0)), Step::Nothing);
    assert_eq!(zoom.answered(1, None, 1.0, view(900.0, 700.0)), Step::Nothing);
}
