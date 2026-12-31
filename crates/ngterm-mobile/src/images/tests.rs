use std::sync::Arc;

use ngterm_term::{PlacementRect, SourceRect};

use super::*;

const CELL: (u32, u32) = (10, 20);
const GRID: (usize, usize) = (8, 4);

fn image(id: u32, format: KittyFormat, (width, height): (u32, u32), pixels: &[u8]) -> KittyImage {
    KittyImage {
        key: KittyImageKey { id, generation: 1 },
        number: 0,
        width,
        height,
        format,
        pixels: Arc::from(pixels),
    }
}

fn placement(id: u32, layer: KittyLayer, z: i32) -> KittyPlacement {
    KittyPlacement {
        image: KittyImageKey { id, generation: 1 },
        placement_id: 0,
        layer,
        z,
        x_offset: 0,
        y_offset: 0,
        rect: PlacementRect {
            pixel_width: 1,
            pixel_height: 1,
            source: SourceRect {
                width: 1,
                height: 1,
                ..SourceRect::default()
            },
            ..PlacementRect::default()
        },
    }
}

fn view(ids: std::ops::RangeInclusive<u32>, placements: Vec<KittyPlacement>) -> KittyView {
    KittyView {
        images: ids
            .map(|id| Arc::new(image(id, KittyFormat::Gray, (1, 1), &[0])))
            .collect(),
        placements,
        cell: CELL,
        ..KittyView::default()
    }
}

/// The ids listed, and the id and layer of each placement in the order drawn.
fn drawn(view: &KittyView) -> (Vec<u32>, Vec<(u32, u8)>) {
    let mut out = Writer::default();
    section(&mut out, view, GRID);
    let bytes = out.into_bytes();
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let images = u32_at(8) as usize;
    let ids: Vec<u32> = (0..images).map(|index| u32_at(12 + index * 20)).collect();
    let start = 12 + images * 20;
    let count = u32_at(start) as usize;
    assert_eq!(bytes.len(), start + 4 + count * 45);
    let placements = (0..count)
        .map(|index| start + 4 + index * 45)
        .map(|at| (ids[u32_at(at) as usize], bytes[at + 4]))
        .collect();
    (ids, placements)
}

#[test]
fn placements_come_in_the_order_ghostty_draws_them_and_empty_ones_not_at_all() {
    let mut flat = placement(1, KittyLayer::AboveText, 0);
    flat.rect.pixel_height = 0;
    let mut sourceless = placement(1, KittyLayer::AboveText, 0);
    sourceless.rect.source.width = 0;
    let shown = view(
        1..=4,
        vec![
            placement(3, KittyLayer::AboveText, 0),
            placement(2, KittyLayer::BelowText, -1),
            placement(1, KittyLayer::BelowText, -1),
            flat,
            sourceless,
            placement(9, KittyLayer::AboveText, 0),
            placement(3, KittyLayer::BelowText, -5),
            placement(2, KittyLayer::BelowBackground, i32::MIN),
        ],
    );
    let (ids, placements) = drawn(&shown);
    assert_eq!(placements, [(2, 0), (3, 1), (1, 1), (2, 1), (3, 2)]);
    assert_eq!(ids, [2, 3, 1, 4], "each once, those on the screen first");
}

#[test]
fn a_flood_keeps_the_frame_small_and_the_top_placements() {
    let many = u32::try_from(MAX_PLACEMENTS).unwrap() + 100;
    let placements = (1..=many).map(|id| placement(id, KittyLayer::AboveText, 0)).collect();
    let (ids, placements) = drawn(&view(1..=many, placements));
    assert_eq!((ids.len(), placements.len()), (MAX_IMAGES, MAX_PLACEMENTS));
    assert_eq!(placements.last(), Some(&(many, 2)));
}

#[test]
fn placements_under_many_that_cover_the_grid_are_left_out() {
    let covering = |id| {
        let mut covering = placement(id, KittyLayer::BelowText, 0);
        // from over the top left to past the bottom right: one grid each, whatever their size
        (covering.rect.column, covering.rect.row, covering.y_offset) = (-3, -2, 5);
        (covering.rect.pixel_width, covering.rect.pixel_height) = (u32::MAX, u32::MAX);
        covering
    };
    let ids = |placements: Vec<KittyPlacement>| -> Vec<u32> {
        let (_, placements) = drawn(&view(1..=20, placements));
        placements.iter().map(|&(id, _)| id).collect()
    };
    assert_eq!(ids((1..=20).map(covering).collect()), (13..=20).collect::<Vec<_>>());

    // off the grid, or next to nothing of it: no matter how large
    let mut beside = covering(1);
    beside.rect.column = 8;
    let mut above = covering(2);
    above.rect.pixel_height = 35;
    let mut small = vec![beside, above];
    small.extend((3..=9).map(covering));
    small.push(placement(10, KittyLayer::AboveText, 0));
    assert_eq!(ids(small), (1..=10).collect::<Vec<_>>());
}

#[test]
fn every_format_comes_as_premultiplied_rgba() {
    let of = |format, bytes: &[u8]| pixels(&image(1, format, (1, 1), bytes)).unwrap().pixels;
    assert_eq!(of(KittyFormat::Gray, &[7]), [7, 7, 7, 255]);
    assert_eq!(of(KittyFormat::GrayAlpha, &[200, 128]), [100, 100, 100, 128]);
    assert_eq!(of(KittyFormat::Rgb, &[1, 2, 3]), [1, 2, 3, 255]);
    assert_eq!(of(KittyFormat::Rgba, &[255, 100, 1, 128]), [128, 50, 1, 128]);
    assert_eq!(of(KittyFormat::Rgba, &[255, 255, 255, 0]), [0, 0, 0, 0]);
    let two = pixels(&image(1, KittyFormat::Gray, (1, 2), &[1, 2])).unwrap();
    assert_eq!((two.width, two.height), (1, 2));
    assert_eq!(two.pixels, [1, 1, 1, 255, 2, 2, 2, 255]);
}

#[test]
fn bytes_that_do_not_fit_the_size_give_no_image() {
    for (size, len) in [
        ((2, 2), 3),
        ((2, 2), 5),
        ((0, 1), 0),
        ((1, 0), 0),
        ((u32::MAX, u32::MAX), 4),
    ] {
        assert_eq!(
            pixels(&image(1, KittyFormat::Gray, size, &vec![0; len])),
            None,
            "{size:?}"
        );
    }
}

#[test]
fn a_large_image_is_averaged_down_to_what_a_phone_can_use() {
    assert_eq!(fitted(4096, 1024), (4096, 1024));
    assert_eq!(fitted(4097, 1), (2049, 1), "over the longest side");
    assert_eq!(fitted(3840, 2160), (1920, 1080), "over the pixels");
    assert_eq!(fitted(10_000, 10_000), (2000, 2000));

    // columns 0 and 255 in turn, the last one alone in its block
    let row: Vec<u8> = (0..4097).map(|x| if x % 2 == 0 { 0 } else { 255 }).collect();
    let scaled = pixels(&image(1, KittyFormat::Gray, (4097, 1), &row)).unwrap();
    assert_eq!((scaled.width, scaled.height), (2049, 1));
    assert_eq!(scaled.pixels.len(), 2049 * 4);
    assert_eq!(&scaled.pixels[4..8], [128, 128, 128, 255]);
    assert_eq!(format!("{scaled:?}"), "PaneImage(2049 x 1)", "no pixels in a log");

    // a clear neighbor does not darken: its color has no weight
    let half: Vec<u8> = (0..4097)
        .flat_map(|x| if x % 2 == 0 { [255; 4] } else { [9, 9, 9, 0] })
        .collect();
    let scaled = pixels(&image(1, KittyFormat::Rgba, (4097, 1), &half)).unwrap();
    assert_eq!(&scaled.pixels[4..8], [128; 4]);
}
