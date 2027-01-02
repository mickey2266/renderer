//! What scripts can call as `host.<name>`. `dom/src/host.ts` has their types.
use crate::Field;
use crate::fields;
use crate::net::Request;
use crate::page::{Page, with};
use crate::pictures::Loaded;
use crate::saved::Job;
use aws_lc_rs::{digest, pbkdf2};
#[cfg(feature = "libass")]
use document::FontSource;
use document::{Shown, Span};
use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use script::{Arg, Call, RawCall};
use std::ffi::c_int;
use std::fs::File;
use std::io::{Read, Write};
use std::num::NonZeroU32;
use std::path::Path;
#[cfg(feature = "libass")]
use subtitles::{Face, Order, Override, Style};
use url::{Url, quirks};

/// The widest a picture is decoded for the page to read.
const WIDEST_BITMAP: u32 = 640;

type Handler = fn(&mut Page, &Call);

pub const ALL: &[(&str, Handler)] = &[
    // The page's tree
    ("createElement", |p, c| {
        p.document.create_element(c.node(0), c.text(1), c.flag(2))
    }),
    ("createText", |p, c| {
        p.document.create_text(c.node(0), c.text(1))
    }),
    ("setText", |p, c| p.document.set_text(c.node(0), c.text(1))),
    ("setRules", |p, c| {
        p.document.set_rules(c.node(0), c.text(1))
    }),
    ("setAttribute", |p, c| {
        p.document
            .set_attribute(c.node(0), c.text(1), c.text_if_any(2))
    }),
    ("setStyle", |p, c| {
        p.document.set_style(c.node(0), c.text(1), c.text_if_any(2))
    }),
    ("setSheet", set_sheet),
    ("isFont", |_, c| c.give_bool(document::is_font(c.bytes(0)))),
    ("addFontFace", |p, c| {
        let (number, weight) = (c.number(0) as u32, c.number(3) as f32);
        p.document
            .add_font_face(number, c.text(1), c.bytes(2), weight, c.flag(4))
    }),
    ("removeFontFace", |p, c| {
        p.document.remove_font_face(c.number(0) as u32)
    }),
    ("insert", |p, c| {
        p.document.insert(c.node(0), c.node(1), some(c.node(2)))
    }),
    ("remove", |p, c| p.document.remove(c.node(0))),
    ("forget", |p, c| p.document.forget(c.node(0))),
    ("setFocus", |p, c| p.document.set_focus(some(c.node(0)))),
    ("pressAt", |p, c| {
        p.document.press_at(c.number(0) as f32, c.number(1) as f32)
    }),
    ("unpress", |p, _| p.document.unpress()),
    // What it looks like
    ("rect", rect),
    ("isDisplayed", |p, c| {
        c.give_bool(p.document.is_displayed(c.node(0)))
    }),
    ("metrics", metrics),
    ("scrollTo", |p, c| {
        p.document.scroll_to(c.node(0), c.number(1), c.number(2))
    }),
    ("scrollOnDisplay", scroll_on_display),
    ("computedStyle", |p, c| {
        c.give_text(&p.document.computed_style(c.node(0), c.text(1)))
    }),
    ("animate", |p, c| {
        let span = Span {
            start: c.number(4),
            end: c.number(5),
            repeats: c.flag(6),
        };
        c.give_bool(
            p.document
                .animate(c.node(0), c.node(1), c.text(2), c.text(3), span, c.flag(7)),
        )
    }),
    ("stopAnimating", |p, c| {
        p.document.stop_animating(c.node(0), c.node(1))
    }),
    ("time", |p, c| c.give(p.document.time())),
    ("supports", |p, c| {
        c.give_bool(p.document.supports(c.text(0)))
    }),
    ("parseTransform", |_, c| {
        if let Some((matrix, is_2d)) = document::parse_transform_matrix(c.text(0)) {
            c.give_numbers(&[&matrix[..], &[f64::from(u8::from(is_2d))]].concat());
        }
    }),
    ("transitions", |p, c| {
        c.give_text(&p.document.transitions(c.node(0)))
    }),
    ("isAnimated", |p, c| {
        c.give_bool(p.document.is_animated(c.node(0)))
    }),
    ("keepViews", |p, c| {
        let parts = c.text(0).split(',').filter_map(|part| part.parse().ok());
        c.give_bool(p.keep_views(&parts.collect::<Vec<u32>>()))
    }),
    ("showViews", show_views),
    ("endViews", |p, _| {
        p.document.end_views();
        p.recorder.drop_views();
    }),
    ("watchSize", |p, c| {
        p.document.watch_size(c.node(0), c.flag(1))
    }),
    ("matches", |p, c| {
        c.give_bool(p.document.matches(c.node(0), c.text(1)))
    }),
    ("offsetParent", |p, c| {
        give_node(c, p.document.offset_parent(c.node(0)))
    }),
    ("closest", |p, c| {
        give_node(c, p.document.closest(c.node(0), c.text(1)))
    }),
    ("query", |p, c| {
        give_node(c, p.document.query(some(c.node(0)), c.text(1)))
    }),
    ("queryAll", query_all),
    ("atPoint", |p, c| {
        give_node(
            c,
            p.document.at_point(c.number(0) as f32, c.number(1) as f32),
        )
    }),
    // Files and requests
    ("runScript", |p, c| {
        p.scripts.push_back((c.node(0), c.text(1).into()))
    }),
    ("read", read),
    ("fetch", fetch),
    ("loadPicture", load_picture),
    ("preparePicture", prepare_picture),
    ("clearPictures", |p, _| p.pictures.clear()),
    ("openBitmap", open_bitmap),
    ("readBitmap", read_bitmap),
    ("closeBitmap", |p, c| drop(p.bitmaps.remove(&c.node(0)))),
    ("showCanvas", show_canvas),
    ("encodePicture", encode_picture),
    ("connect", |p, c| {
        p.sockets.connect(c.node(0), c.text(1).into())
    }),
    ("send", |p, c| p.sockets.send(c.node(0), c.text(1).into())),
    ("disconnect", |p, c| p.sockets.close(c.node(0))),
    // Subtitles
    #[cfg(feature = "libass")]
    ("assOpen", ass_open),
    #[cfg(feature = "libass")]
    ("assTrack", |p, c| {
        let data = c.bytes(1).to_vec();
        let order = if c.flag(2) {
            Order::Read(data)
        } else {
            Order::Open(data)
        };
        p.subtitles.order(c.node(0), order)
    }),
    #[cfg(feature = "libass")]
    ("assEvents", ass_events),
    #[cfg(feature = "libass")]
    ("assFont", |p, c| {
        let font = (c.text(1).to_string(), c.bytes(2).to_vec());
        p.subtitles.order(c.node(0), Order::Fonts(vec![font]))
    }),
    #[cfg(feature = "libass")]
    ("assFontFiles", ass_font_files),
    #[cfg(feature = "libass")]
    ("assSet", ass_set),
    #[cfg(feature = "libass")]
    ("assStyle", ass_style),
    #[cfg(feature = "libass")]
    ("assClock", |p, c| {
        p.subtitles.set_clock(c.node(0), c.number(1), c.number(2))
    }),
    #[cfg(feature = "libass")]
    ("assClose", |p, c| p.subtitles.close(c.node(0))),
    #[cfg(feature = "libass")]
    ("assOnGpu", |p, c| p.subtitles.draw_on_gpu(c.flag(0))),
    // What is saved
    ("storage", storage),
    ("setStorage", set_storage),
    ("database", database),
    // The app
    ("post", |p, c| p.app.on_message(c.text(0))),
    ("openLink", |p, c| p.app.on_link(c.text(0))),
    ("reload", |p, _| p.is_reloading = true),
    ("editField", |p, c| {
        let changed = change(c).is_some_and(|change| p.document.edit(c.node(0), change));
        c.give_bool(changed)
    }),
    ("fieldState", field_state),
    ("selectedText", |p, c| {
        if let Some(text) = p.document.selected_text(c.node(0)) {
            c.give_text(&text);
        }
    }),
    ("focusField", focus_field),
    ("keyboard", |p, c| p.app.on_keyboard(c.flag(0))),
    ("editMenu", |p, c| fields::show_menu(p, c.flag(0))),
    ("copy", |p, c| c.give_bool(p.app.on_copy(c.text(0)))),
    ("paste", |p, c| c.give_bool(p.app.on_paste())),
    ("pickFiles", |p, c| {
        c.give_bool(p.app.on_pick_files(c.flag(0), c.text(1)))
    }),
    // Odds and ends
    ("now", |p, c| c.give(p.began.elapsed().as_secs_f64() * 1e3)),
    ("log", |_, c| log::info!(target: "page", "{}", c.text(0))),
    ("encode", |_, c| c.give_bytes(c.text(0).as_bytes())),
    ("decode", |_, c| {
        c.give_text(&String::from_utf8_lossy(c.bytes(0)))
    }),
    ("inflate", inflate),
    ("digest", |_, c| {
        if let Some((hash, _)) = hash(c.text(0)) {
            c.give_bytes(digest::digest(hash, c.bytes(1)).as_ref());
        }
    }),
    ("pbkdf2", derive_bits),
    ("random", random),
    ("parseUrl", parse_url),
    ("changeUrl", change_url),
    #[cfg(feature = "inspect")]
    ("reply", |p, c| p.reply = c.text(0).into()),
    #[cfg(feature = "inspect")]
    ("stats", |p, c| {
        c.give_text(&format!("{:?}, heap {:?} MB", p.stats, p.script.heap()))
    }),
    #[cfg(feature = "inspect")]
    ("trace", |_, c| match c.text(0) {
        "stop" => c.give_text(&crate::trace::recording::stop()),
        order => crate::trace::recording::start(order == "calls"),
    }),
    #[cfg(feature = "inspect")]
    ("press", |p, c| {
        for is_down in [true, false] {
            p.handle.key(crate::Key {
                name: c.text(0).into(),
                code: c.number(1) as u32,
                is_down,
                repeats: 0,
                modifiers: 0,
            });
        }
    }),
];

pub extern "C" fn handle(call: *mut RawCall, op: c_int) {
    let call = unsafe { Call::new(call) };
    let (name, handler) = ALL[op as usize];
    #[cfg(not(feature = "inspect"))]
    let _ = name;
    #[cfg(feature = "inspect")]
    let _section = crate::trace::Section::begin(name);
    with(|page| handler(page, &call));
}

fn some(node: u32) -> Option<u32> {
    (node > 0).then_some(node)
}

fn give_node(call: &Call, node: Option<u32>) {
    call.give(node.unwrap_or(0) as f64);
}

/// What a page may name is never outside its app.
fn file(page: &Page, path: &str) -> Option<Vec<u8>> {
    if path.contains("..") {
        None
    } else {
        page.files.read(path)
    }
}

fn set_sheet(page: &mut Page, call: &Call) {
    let path = call.text(1);
    if let Some(css) = file(page, path) {
        page.document
            .set_sheet(call.node(0), path, &String::from_utf8_lossy(&css));
    }
}

fn rect(page: &mut Page, call: &Call) {
    let r = page.document.rect(call.node(0));
    page.script
        .set_numbers(&[r.x0, r.y0, r.width(), r.height()]);
}

fn scroll_on_display(page: &mut Page, call: &Call) {
    let Some(key) = page.document.scroll_key(call.node(0)) else {
        return;
    };
    let Some(reach) = page.document.reach(key) else {
        return;
    };
    let scale = page.document.scale() as f64;
    let pans = [call.number(2) == 1.0, call.number(3) == 1.0];
    let at = kurbo::Vec2::new(call.number(4), call.number(5)) * scale;
    let pointer = call.number(1) as u32;
    page.handle
        .scrolls
        .hand_over(pointer, key, reach, pans, at, scale);
}

fn metrics(page: &mut Page, call: &Call) {
    let m = page.document.metrics(call.node(0));
    let pairs = [
        m.scroll,
        m.scroll_size,
        m.client_size,
        m.offset,
        m.offset_size,
        m.scroll_min,
    ];
    page.script
        .set_numbers(pairs.map(|(a, b)| [a, b]).as_flattened());
}

fn show_views(page: &mut Page, call: &Call) {
    let views = call.text(1).lines().filter_map(|line| {
        let mut words = line.split(' ');
        let number = words.next()?.parse().ok()?;
        let is_old = words.next()? == "old";
        let part = words.next()?.parse().ok()?;
        let shown = if is_old {
            Shown::Old(part)
        } else {
            Shown::New(part)
        };
        Some((number, shown))
    });
    page.document
        .show_views(call.node(0), &views.collect::<Vec<_>>());
}

fn query_all(page: &mut Page, call: &Call) {
    let found = page.document.query_all(some(call.node(0)), call.text(1));
    call.give_numbers(&found.into_iter().map(f64::from).collect::<Vec<_>>());
}

fn inflate(_: &mut Page, call: &Call) {
    let data = call.bytes(1);
    let mut out = Vec::new();
    let read = match call.text(0) {
        "deflate" => ZlibDecoder::new(data).read_to_end(&mut out),
        "deflate-raw" => DeflateDecoder::new(data).read_to_end(&mut out),
        "gzip" => GzDecoder::new(data).read_to_end(&mut out),
        _ => return,
    };
    if read.is_ok() {
        call.give_bytes(&out);
    }
}

fn hash(name: &str) -> Option<(&'static digest::Algorithm, pbkdf2::Algorithm)> {
    Some(match name {
        "SHA-1" => (&digest::SHA1_FOR_LEGACY_USE_ONLY, pbkdf2::PBKDF2_HMAC_SHA1),
        "SHA-256" => (&digest::SHA256, pbkdf2::PBKDF2_HMAC_SHA256),
        "SHA-384" => (&digest::SHA384, pbkdf2::PBKDF2_HMAC_SHA384),
        "SHA-512" => (&digest::SHA512, pbkdf2::PBKDF2_HMAC_SHA512),
        _ => return None,
    })
}

fn derive_bits(_: &mut Page, call: &Call) {
    let (Some((_, hmac)), Some(iterations)) =
        (hash(call.text(0)), NonZeroU32::new(call.number(3) as u32))
    else {
        return;
    };
    let mut bytes = vec![0; call.number(4) as usize];
    pbkdf2::derive(hmac, iterations, call.bytes(2), call.bytes(1), &mut bytes);
    call.give_bytes(&bytes);
}

fn read(page: &mut Page, call: &Call) {
    if let Some(file) = file(page, call.text(0)) {
        call.give_bytes(&file);
    }
}

fn fetch(page: &mut Page, call: &Call) {
    let id = call.number(0);
    let request = Request {
        method: call.text(1).into(),
        url: call.text(2).into(),
        headers: call.text(3).into(),
        body: call.bytes(4).to_vec(),
    };
    let (client, handle) = (page.client.clone(), page.handle.clone());
    page.requests.run(move || {
        let answer = client.send(&request);
        handle.answer(move |script| {
            match answer {
                Ok(r) => script.call(
                    c"hostFetched",
                    &[
                        Arg::Number(id),
                        Arg::Number(r.status as f64),
                        Arg::Text(&r.url),
                        Arg::Text(&r.headers),
                        Arg::Bytes(&r.body),
                    ],
                ),
                Err(reason) => script.call(
                    c"hostFetched",
                    &[Arg::Number(id), Arg::Number(0.0), Arg::Text(&reason)],
                ),
            };
        });
    });
}

/// From its address, or from the file itself when the page has it.
fn load_picture(page: &mut Page, call: &Call) {
    let id = call.number(0);
    let handle = page.handle.clone();
    let done = move |loaded: Option<Loaded>| {
        handle.answer(move |script| {
            let mut args = vec![Arg::Number(id)];
            if let Some(l) = &loaded {
                args.extend([
                    Arg::Text(&l.name),
                    Arg::Number(l.width as f64),
                    Arg::Number(l.height as f64),
                ]);
            }
            script.call(c"hostPicture", &args);
        });
    };
    match (call.text_if_any(1), call.text_if_any(3)) {
        (Some(url), _) => page.pictures.fetch(url.into(), done),
        (None, Some(name)) => page.pictures.recall(name.into(), done),
        (None, None) => page.pictures.take_file(call.bytes(2).to_vec(), done),
    }
}

fn prepare_picture(page: &mut Page, call: &Call) {
    let id = call.number(0);
    let name = call.text(1).to_string();
    let size = (call.number(2) as u32, call.number(3) as u32);
    let handle = page.handle.clone();
    let pictures = page.pictures.clone();
    pictures.prepare(call.text(1), size, move || {
        handle.answer(move |script| {
            let [width, height] = [size.0, size.1].map(|v| Arg::Number(v as f64));
            script.call(
                c"hostPicture",
                &[Arg::Number(id), Arg::Text(&name), width, height],
            );
        });
    });
}

fn open_bitmap(page: &mut Page, call: &Call) {
    let id = call.node(0);
    let handle = page.handle.clone();
    page.pictures
        .open(call.text(1), WIDEST_BITMAP, move |bitmap| {
            handle.answer(move |script| {
                let (width, height) = bitmap.as_ref().map_or((0, 0), |b| b.dimensions());
                if let Some(bitmap) = bitmap {
                    with(|page| page.bitmaps.insert(id, bitmap));
                }
                script.call(
                    c"hostBitmap",
                    &[id, width, height].map(|v| Arg::Number(v as f64)),
                );
            });
        });
}

/// The pixels of a part of a bitmap, at another size.
fn read_bitmap(page: &mut Page, call: &Call) {
    let Some(bitmap) = page.bitmaps.get(&call.node(0)) else {
        return;
    };
    let [x, y, width, height, to_width, to_height] =
        std::array::from_fn(|i| call.number(i as c_int + 1).max(0.0).round() as u32);
    let part = image::imageops::crop_imm(bitmap, x, y, width.max(1), height.max(1));
    call.give_bytes(&image::imageops::thumbnail(&*part, to_width, to_height));
}

fn show_canvas(page: &mut Page, call: &Call) {
    let node = call.node(0);
    let size = (call.number(1) as u32, call.number(2) as u32);
    let name = page
        .pictures
        .take_canvas(node, size, call.bytes(3).to_vec());
    page.document.set_attribute(node, "src", Some(&name));
    call.give_text(&name);
}

#[cfg(feature = "libass")]
fn ass_open(page: &mut Page, call: &Call) {
    let node = call.node(0);
    let size = (call.number(1) as u32, call.number(2) as u32);
    let (name, key) = page.pictures.take_surface(node, size);
    let wake = page.wake_display.clone();
    if page.subtitles.open(node, key, size, move || wake()) {
        page.document.set_attribute(node, "src", Some(&name));
        call.give_text(&name);
    }
}

#[cfg(feature = "libass")]
fn ass_events(page: &mut Page, call: &Call) {
    let times = call
        .bytes(2)
        .as_chunks::<8>()
        .0
        .iter()
        .map(|t| f64::from_le_bytes(*t) as i64);
    let times: Vec<i64> = times.collect();
    let lines = call.text(1).split('\n').zip(times.as_chunks::<2>().0);
    let events =
        lines.map(|(line, &[start, duration])| (line.as_bytes().to_vec(), start, duration));
    page.subtitles
        .order(call.node(0), Order::Events(events.collect()));
}

#[cfg(feature = "libass")]
fn ass_font_files(page: &mut Page, call: &Call) {
    let (node, subtitles) = (call.node(0), page.subtitles.clone());
    let paths: Vec<String> = call.text(1).lines().map(String::from).collect();
    page.requests.run(move || {
        let fonts: Vec<_> = paths
            .into_iter()
            .filter_map(|path| match std::fs::read(&path) {
                Ok(data) => Some((path, data)),
                Err(e) => {
                    log::warn!("subtitle font {path}: {e}");
                    None
                }
            })
            .collect();
        if !fonts.is_empty() {
            subtitles.order(node, Order::Fonts(fonts));
        }
    });
}

#[cfg(feature = "libass")]
fn ass_set(page: &mut Page, call: &Call) {
    let (a, b) = (call.number(2), call.number(3));
    let order = match call.text(1) {
        "video" => Order::VideoSize(a as i32, b as i32),
        "frameRate" => Order::FrameRate(a),
        "delay" => Order::Delay(a),
        "linePosition" => Order::LinePosition(a),
        "sides" => Order::Sides(a as i32),
        "fontScale" => Order::FontScale(a),
        "threads" => Order::Threads(a as i32),
        _ => return,
    };
    page.subtitles.order(call.node(0), order);
}

#[cfg(feature = "libass")]
fn ass_style(page: &mut Page, call: &Call) {
    let how = match call.text(1) {
        "force" => Override::Force,
        "scale" => Override::Scale,
        _ => Override::None,
    };
    let bold = call.flag(9);
    let face = page
        .document
        .font_source(call.text(2), bold)
        .map(|source| match source {
            FontSource::System(path, index) => Face::File(path, index),
            FontSource::Page(number, data) => Face::Page(number, data),
        });
    let style = Style {
        font: String::new(),
        color: call.number(3) as u32,
        outline_color: call.number(4) as u32,
        back_color: call.number(5) as u32,
        outline: call.number(6),
        shadow: call.number(7),
        border_style: call.number(8) as i32,
        bold,
    };
    page.subtitles
        .order(call.node(0), Order::Style(how, style, face));
}

fn encode_picture(_: &mut Page, call: &Call) {
    let mut file = std::io::Cursor::new(Vec::new());
    let (width, height) = (call.number(0) as u32, call.number(1) as u32);
    let picture = image::RgbaImage::from_raw(width, height, call.bytes(2).to_vec());
    if picture.is_some_and(|p| p.write_to(&mut file, image::ImageFormat::Png).is_ok()) {
        call.give_bytes(file.get_ref());
    }
}

fn storage(page: &mut Page, call: &Call) {
    if let Ok(text) = std::fs::read_to_string(&page.storage) {
        call.give_text(&text);
    }
}

/// Through a new file moved over the old, so that losing power leaves one of them whole.
fn set_storage(page: &mut Page, call: &Call) {
    let json = call.text(0);
    if save(&page.storage, json).is_ok() {
        page.app.on_storage(json);
    }
}

pub(crate) fn save(path: &Path, text: &str) -> std::io::Result<()> {
    let new = path.with_extension("new");
    let mut file = File::create(&new)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&new, path)
}

fn database(page: &mut Page, call: &Call) {
    let id = call.number(0);
    let handle = page.handle.clone();
    let job = Job {
        kind: call.text(1).into(),
        store: call.text(2).into(),
        key: call.text(3).into(),
        value: call.text(4).into(),
        done: Box::new(move |answer| {
            handle.answer(move |script| {
                let mut args = vec![Arg::Number(id)];
                args.extend(answer.as_deref().map(Arg::Text));
                script.call(c"hostDatabase", &args);
            });
        }),
    };
    let _ = page.saved.send(job);
}

fn change<'a>(call: &'a Call) -> Option<document::Edit<'a>> {
    use document::{Edit, Pick, To};
    let (a, b, text) = (call.number(2), call.number(3), call.text(4));
    Some(match call.text(1) {
        "insert" => Edit::Insert(text),
        "compose" => Edit::Compose(text, a as usize),
        "endCompose" => Edit::EndCompose,
        "delete" => Edit::Delete {
            forward: a != 0.0,
            word: b != 0.0,
        },
        "move" => Edit::Move {
            to: match text {
                "left" => To::Left,
                "right" => To::Right,
                "up" => To::Up,
                "down" => To::Down,
                "wordLeft" => To::WordLeft,
                "wordRight" => To::WordRight,
                "lineStart" => To::LineStart,
                "lineEnd" => To::LineEnd,
                "start" => To::Start,
                "end" => To::End,
                _ => return None,
            },
            extend: a != 0.0,
        },
        "select" => Edit::Select {
            anchor: a as usize,
            focus: b as usize,
        },
        "selectAll" => Edit::SelectAll,
        "point" => Edit::Point {
            x: a as f32,
            y: b as f32,
            pick: match text {
                "word" => Pick::Word,
                "extend" => Pick::Extend,
                _ => Pick::Caret,
            },
        },
        _ => return None,
    })
}

fn field_state(page: &mut Page, call: &Call) {
    let Some(state) = page.document.field_state(call.node(0)) else {
        return;
    };
    let (start, end) = state.composing.unwrap_or((usize::MAX, usize::MAX));
    let numbers = [state.anchor, state.focus, start, end]
        .map(|n| if n == usize::MAX { -1.0 } else { n as f64 });
    page.script.set_numbers(&numbers);
    call.give_text(&state.value);
}

fn focus_field(page: &mut Page, call: &Call) {
    let mut about = call.text(1).split('\t').map(String::from);
    let mut next = || about.next().unwrap_or_default();
    let field = Some(call.node(0)).filter(|id| *id != 0).map(|id| Field {
        id,
        kind: next(),
        mode: next(),
        autocomplete: next(),
        enter: next(),
        capitalize: next(),
        ..Default::default()
    });
    page.fields.focus(field, call.text(2));
    fields::tell(page);
}

fn random(_: &mut Page, call: &Call) {
    let mut bytes = vec![0; call.number(0) as usize];
    let source = std::fs::File::open("/dev/urandom");
    if source.and_then(|mut f| f.read_exact(&mut bytes)).is_ok() {
        call.give_bytes(&bytes);
    }
}

/// An address's parts on a line each, in the order of `PARTS` in `dom/src/url.ts`.
fn parts(url: &Url) -> String {
    use quirks as q;
    [
        q::href(url),
        &q::origin(url),
        q::protocol(url),
        q::username(url),
        q::password(url),
        q::host(url),
        q::hostname(url),
        q::port(url),
        q::pathname(url),
        q::search(url),
        q::hash(url),
    ]
    .join("\n")
}

fn parse_url(_: &mut Page, call: &Call) {
    let base = call.text_if_any(1).and_then(|base| Url::parse(base).ok());
    if let Ok(url) = Url::options().base_url(base.as_ref()).parse(call.text(0)) {
        call.give_text(&parts(&url));
    }
}

fn change_url(_: &mut Page, call: &Call) {
    let Ok(mut url) = Url::parse(call.text(0)) else {
        return;
    };
    let value = call.text(2);
    // One that doesn't fit leaves the address as it was.
    let _ = match call.text(1) {
        "protocol" => quirks::set_protocol(&mut url, value),
        "username" => quirks::set_username(&mut url, value),
        "password" => quirks::set_password(&mut url, value),
        "host" => quirks::set_host(&mut url, value),
        "hostname" => quirks::set_hostname(&mut url, value),
        "port" => quirks::set_port(&mut url, value),
        "pathname" => {
            quirks::set_pathname(&mut url, value);
            Ok(())
        }
        "search" => {
            quirks::set_search(&mut url, value);
            Ok(())
        }
        "hash" => {
            quirks::set_hash(&mut url, value);
            Ok(())
        }
        _ => Ok(()),
    };
    call.give_text(&parts(&url));
}
