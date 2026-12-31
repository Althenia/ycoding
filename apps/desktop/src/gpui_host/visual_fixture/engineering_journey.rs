use super::*;
use crate::meeting::{Command, Engineering, ReviewPage};
use meeting::EngineeringAction as Event;
use serde_json::{Value, json};
use ycoding_client::meeting::Review;

const QUESTION: &str = "meeting-engineering-question";
const PATHS: &str = "meeting-engineering-paths";
const ASK: &str = "ข้อตกลงเรื่อง data_date เปลี่ยนอย่างไร?";
const SELECTED_WORD: &str = "เรื่อง";
const FILE: &str = "contracts/events.json";
const CORRECTED: &str = "ถอนข้อเสนอแล้ว · data_date ยังไม่บังคับ";
const OPEN_WORK: &str = "meeting-engineering-open-work";
const PREVIOUS: &str = "Open previous work";
const CURRENT: &str = "Open work Session";

fn question_selection() -> Marks {
    let (prefix, _) = ASK
        .split_once(SELECTED_WORD)
        .expect("Thai selection in question");
    (
        prefix.encode_utf16().count(),
        SELECTED_WORD.encode_utf16().count(),
    )
}

fn review(finding: bool) -> Result<Review, String> {
    let citation = json!({"id":"contracts","path":FILE,"revision":"f42d9bd","first_line":41,"last_line":44,"excerpt":"\"data_date\": { \"type\": \"string\", \"format\": \"date\" }\n\"required\": [\"event_id\"]"});
    let mut facts = vec![json!({
        "finding":{"id":"f1","text":"Keep data_date optional until the API and client tests agree.","status":"proposed","segment_ids":["s1","s2","s3"]},
        "kind":"impact","revision":"f4","acceptance":"An event without data_date must succeed. Preserve the supplied date when present.","citations":[citation]
    })];
    let mut moments = vec![
        json!({"segment":{"id":"s1","text":"เสนอให้ data_date เป็น required","source":"remote","start_ms":12300,"end_ms":15500,"translated_text":"Proposed: make data_date required."},"revision":2,"finalised":true,"track":"mixed","languages":["th","en"]}),
        json!({"segment":{"id":"s2","text":"Slide: data_date · optional","source":"ocr","start_ms":19500},"revision":1,"finalised":true,"source_id":"slides","evidence_id":"slide-8","frame_id":"page_08","evidence_revision":1,"flags":["Conflicting evidence"]}),
        json!({"segment":{"id":"s3","text":"ขอถอนข้อเสนอนี้ก่อน เนื่องจากระบบเดิมยังไม่ส่งวันที่และการกำหนดให้เป็นข้อมูลบังคับจะทำให้คำขอเดิมถูกปฏิเสธโดยไม่จำเป็น เรายังไม่เปลี่ยนสัญญา API จนกว่าจะยืนยันผลทดสอบครบถ้วน","source":"remote","start_ms":32800,"end_ms":41000},"revision":1,"finalised":true,"speaker":"Pim","track":"remote","languages":["th"]}),
    ];
    if !finding {
        for n in 4..=18 {
            moments.push(json!({"segment":{"id":format!("s{n}"),"text":format!("ตัวอย่างที่ {n} · Check compatibility with existing clients and keep the original timestamp."),"source":"remote","start_ms":n*12000},"revision":1,"finalised":true,"track":"remote"}));
            facts.push(json!({"finding":{"id":format!("f{n}"),"text":format!("ตรวจสอบกรณีที่ {n} · Should missing dates be included in the import report?"),"status":"proposed","segment_ids":[format!("s{n}")]},"kind":"question","revision":"1"}));
        }
    }
    serde_json::from_value(json!({
        "project":"Events API", "analysis_session":"ses_analysis",
        "cards":[{"meeting":{"meeting_id":"m1","session_id":"ses_carrier","title":"API · วันที่และเวลา","status":"stopped","created_at":"2026-09-27T19:00:00Z","updated_at":"2026-09-27T19:27:00Z","elapsed_ms":1620000},"source":"YMinutes","coverage":"Partial · 1 gap","unresolved":facts.len(),"revision":"r3"}],
        "sources":[citation],"moments":moments,"conclusions":facts
    })).map_err(|e| e.to_string())
}

struct Source {
    fixture: Fixture,
    actions: RefCell<Vec<Intent>>,
}

impl Application for Source {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        if let Intent::Meeting(req) = &intent {
            if !req.command.history() && !req.command.writes() {
                return Ok(());
            }
            let mut snapshot = self.fixture.state.borrow_mut();
            let current = req.revision == 1
                && req.directory == snapshot.meeting.directory
                && req.id.is_none()
                && Arc::make_mut(&mut snapshot).meeting.begin(req);
            self.actions.borrow_mut().push(intent);
            return current.then_some(()).ok_or("Stale engineering request");
        }
        if matches!(
            intent,
            Intent::SelectSession { .. }
                | Intent::Send(_)
                | Intent::Stop { .. }
                | Intent::ManageSession { .. }
                | Intent::Answer(_)
                | Intent::RecoverGuardrail { .. }
        ) {
            self.actions.borrow_mut().push(intent);
            return Ok(());
        }
        self.fixture.submit(intent)
    }
    fn snapshot(&self) -> Arc<State> {
        self.fixture.snapshot()
    }
    fn drain_attention(&self) -> (ui::Connection, Vec<Value>) {
        self.fixture.drain_attention()
    }
    fn shutdown(&self) {}
}

struct Journey {
    window: gpui::WindowHandle<Root>,
    source: Rc<Source>,
    output: PathBuf,
    size: (u16, u16),
}

enum ThaiText {
    Question,
    Body,
}

enum WorkStage {
    Completed,
    Corrected,
    Refreshed,
    Reconfirmed,
}

impl ThaiText {
    fn bounds(self, geometry: &Geometry) -> Result<[f32; 4], String> {
        let rect = |id: &str| {
            geometry
                .get(id)
                .copied()
                .filter(|[_, _, w, h]| *w > 0. && *h > 0.)
                .ok_or_else(|| format!("Missing or empty {id}"))
        };
        let inside = |id: &str, container: &str| {
            let target @ [x, y, w, h] = rect(id)?;
            let viewport @ [left, top, width, height] = rect(container)?;
            if x < left || y < top || x + w > left + width || y + h > top + height {
                return Err(format!(
                    "{id} not fully visible: {target:?} outside {container} {viewport:?}"
                ));
            }
            Ok(target)
        };
        let split = geometry.contains_key("meeting-engineering-split");
        let reading = "meeting-engineering-reading";
        match self {
            Self::Question => {
                inside(
                    QUESTION,
                    if split {
                        "meeting-engineering-review"
                    } else {
                        reading
                    },
                )?;
                inside("app-field-meeting-engineering-question", QUESTION)
            }
            Self::Body => {
                let pane = if split {
                    "meeting-engineering-evidence"
                } else {
                    reading
                };
                let id = "meeting-engineering-moment-2";
                let [x, y, w, _] = inside(id, pane)?;
                let [_, correct, _, _] = inside("meeting-engineering-correct-2", id)?;
                Ok([x, y, w, correct - y])
            }
        }
    }
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
struct Ink {
    height: f32,
    area: f32,
}

impl Ink {
    fn measure(
        [x, y, w, h]: [f32; 4],
        scale: f32,
        ink: u32,
        pixel: impl Fn(u32, u32) -> Option<[u8; 4]>,
    ) -> Result<Self, String> {
        let mut first = u32::MAX;
        let mut last = 0;
        let mut pixels = 0;
        for row in (y * scale).round() as u32..((y + h) * scale).round() as u32 {
            for col in (x * scale).round() as u32..((x + w) * scale).round() as u32 {
                let [r, g, b, _] =
                    pixel(col, row).ok_or("Thai measurement outside rendered image")?;
                if [r, g, b]
                    .into_iter()
                    .zip([16, 8, 0])
                    .all(|(value, shift)| value.abs_diff((ink >> shift) as u8) <= 24)
                {
                    first = first.min(row);
                    last = row;
                    pixels += 1;
                }
            }
        }
        if pixels == 0 {
            return Err("Missing primary text ink in the Thai capture".into());
        }
        Ok(Self {
            height: (last - first + 1) as f32 / scale,
            area: pixels as f32 / (scale * scale),
        })
    }
}

fn review_controls(finding: bool) -> Result<Geometry, String> {
    [
        "analyze",
        "back",
        "refresh",
        "rename",
        "delete",
        "question",
        "paths",
        "open-analysis",
        "reading",
        "finding-0",
        "evidence",
        "filter",
        "citation-0",
        "moment-2",
    ]
    .into_iter()
    .chain(
        finding
            .then_some(["reject", "confirm"])
            .into_iter()
            .flatten(),
    )
    .map(|id| {
        probe(&format!("meeting-engineering-{id}"))
            .filter(|[_, _, w, h]| *w > 0. && *h > 0.)
            .map(|rect| (id.to_owned(), rect))
            .ok_or_else(|| format!("Missing review control {id}"))
    })
    .collect()
}

fn check_controls(
    before: &Geometry,
    stage: &str,
    failures: &mut Vec<String>,
) -> Result<(), String> {
    let edges = |[x, y, w, h]: [f32; 4]| [x, y, x + w, y + h];
    let after = review_controls(before.contains_key("confirm"))?;
    for (id, expected) in before {
        let actual = after[id];
        if edges(*expected)
            .into_iter()
            .zip(edges(actual))
            .any(|(a, b)| (a - b).abs() > 1.)
        {
            failures.push(format!("{stage}: {id} moved {expected:?} → {actual:?}"));
        }
    }
    Ok(())
}

impl Journey {
    fn update<T>(
        &self,
        cx: &mut gpui::AsyncApp,
        run: impl FnOnce(&mut Desktop, &mut Window, &mut Context<Root>) -> T,
    ) -> Result<T, String> {
        self.window
            .update(cx, |root, window, cx| {
                root.0
                    .as_mut()
                    .map(|d| run(d, window, cx))
                    .ok_or("Meeting window not initialized")
            })
            .map_err(|e| e.to_string())?
            .map_err(str::to_owned)
    }

    fn draw(&self, cx: &mut gpui::AsyncApp) -> Result<(), String> {
        self.update(cx, |desktop, window, cx| {
            desktop.refresh(window, cx);
            desktop.update_inputs();
            cx.notify();
        })?;
        draw_scene(self.window.into(), cx)
    }

    fn quiet(&self, label: &str) -> Result<(), String> {
        let count = self.source.actions.borrow().len();
        if count != 0 {
            return Err(format!(
                "Unexpected admission at {label}: expected 0, got {count}"
            ));
        }
        Ok(())
    }

    fn expect(&self, cx: &mut gpui::AsyncApp, command: Command, label: &str) -> Result<(), String> {
        let actions = self.source.actions.take();
        if !matches!(actions.as_slice(),[Intent::Meeting(req)] if req.command==command) {
            return Err(format!(
                "Expected exactly one scoped {label} request, got {} actions",
                actions.len()
            ));
        }
        self.draw(cx)?;
        let snapshot = self.source.snapshot();
        if command.writes() != snapshot.meeting.busy || command.writes() == snapshot.meeting.reading
        {
            return Err(format!("Controller refused {label}"));
        }
        Ok(())
    }

    fn dispatch(&self, cx: &mut gpui::AsyncApp, event: Event) -> Result<(), String> {
        self.update(cx, |desktop, window, cx| {
            desktop.meeting_action(meeting::Action::Engineering(event), window, cx)
        })?;
        self.draw(cx)
    }

    fn project(
        &self,
        cx: &mut gpui::AsyncApp,
        page: &ReviewPage,
        review: &Review,
    ) -> Result<(), String> {
        review.check(page.meeting.as_deref(), page.finding.as_deref())?;
        {
            let mut snapshot = self.source.fixture.state.borrow_mut();
            let view = &mut Arc::make_mut(&mut snapshot).meeting;
            view.reading = false;
            view.busy = false;
            view.selected_recent = Some(review.cards[0].meeting.clone());
            let state = &mut view.engineering;
            state.pending = None;
            state.issue = None;
            state.revision = Some(1);
            state.page = page.clone();
            state.review = Some(Arc::new(review.clone()));
        }
        self.draw(cx)
    }

    fn save(&self, cx: &mut gpui::AsyncApp, name: &str) -> Result<(), String> {
        self.capture(cx, name, None).map(|_| ())
    }

    fn capture(
        &self,
        cx: &mut gpui::AsyncApp,
        name: &str,
        sample: Option<ThaiText>,
    ) -> Result<Option<Ink>, String> {
        self.draw(cx)?;
        self.quiet(name)?;
        let geometry = GEOMETRY
            .with(|g| g.borrow().clone())
            .ok_or("No engineering geometry")?;
        let (width, height) = self.size;
        let (image, theme, actual, reduced, private, active, rem, scale) =
            self.update(cx, |d, w, cx| {
                (
                    w.render_to_image(),
                    d.appearance.theme,
                    w.viewport_size(),
                    cx.reduce_motion() && d.appearance.animations && !gpui_view::frame_motion(),
                    d.composer.text() == DRAFT
                        && d.draft.text() == DRAFT
                        && d.state.chat.selected_session.as_deref() == Some("ses_carrier"),
                    w.is_window_active(),
                    f32::from(w.rem_size()),
                    w.scale_factor(),
                )
            })?;
        if active
            || activation_requests() != 0
            || !private
            || !reduced
            || motion::running() != 0
            || motion::pulsing() != 0
        {
            return Err(format!(
                "Focus, draft, Session or reduced-motion invariant failed at {name}: active={active} private={private} reduced={reduced} animations={}",
                motion::running()
            ));
        }
        if actual != size(px(f32::from(width)), px(f32::from(height))) {
            return Err(format!("Expected {width}x{height}, got {actual:?}"));
        }
        for (id, [x, _, w, _]) in &geometry {
            if id.starts_with("meeting-engineering-")
                && (*x < -1. || *w <= 0. || x + w > f32::from(width) + 1.)
            {
                return Err(format!(
                    "{id} clipped horizontally at {name}: x={x}, width={w}"
                ));
            }
        }
        let stem = format!("{name}-{theme}");
        let image = image.map_err(|e| e.to_string())?;
        image
            .save(self.output.join(format!("{stem}.png")))
            .map_err(|e| e.to_string())?;
        let ink = sample
            .map(|text| {
                Ink::measure(
                    text.bounds(&geometry)?,
                    scale,
                    presentation::shell_palette(theme, false).ink,
                    |x, y| image.get_pixel_checked(x, y).map(|pixel| pixel.0),
                )
            })
            .transpose()
            .map_err(|error| format!("{stem}: {error}"))?;
        let capture = json!({"scene":"engineering-journey","boundary":"synthetic application","nativeInputsMirrored":true,"appearance":theme,"viewport":[width,height],"reducedMotion":reduced,"animations":motion::running(),"geometry":geometry,"rem":rem,"thaiInk":ink});
        fs::write(
            self.output.join(format!("{stem}.json")),
            capture.to_string(),
        )
        .map_err(|e| e.to_string())?;
        Ok(ink)
    }

    fn theme(&self, cx: &mut gpui::AsyncApp, theme: &'static str) -> Result<(), String> {
        self.update(cx, |d, _, cx| {
            d.appearance.theme = theme;
            d.apply_theme(cx);
        })
    }

    fn themes(&self, cx: &mut gpui::AsyncApp, label: &str) -> Result<(), String> {
        for theme in ["dark", "light"] {
            self.theme(cx, theme)?;
            self.save(cx, label)?;
        }
        Ok(())
    }

    fn work_pixels(
        &self,
        cx: &mut gpui::AsyncApp,
        label: &'static str,
        scene: &str,
        failures: &mut Vec<String>,
    ) -> Result<Vec<u8>, String> {
        let pane @ [left, top, width, height] =
            probe("meeting-engineering-reading").ok_or("No work pane")?;
        let button @ [x, y, w, h] = probe(OPEN_WORK).ok_or("Missing linked work button")?;
        let (image, scale, theme, line) = self.update(cx, |d, window, _| {
            let mut run = window.text_style().to_run(label.len());
            run.font = crate::fonts::sans_font(crate::fonts::BODY_WEIGHT, false);
            let line = window.text_system().shape_line(
                label.into(),
                px(presentation::tokens::BODY.size),
                &[run],
                None,
            );
            (
                window.render_to_image(),
                window.scale_factor(),
                d.appearance.theme,
                line,
            )
        })?;
        let image = image.map_err(|e| e.to_string())?;
        if probe(&format!("{OPEN_WORK}={label}")) != Some(button) {
            failures.push(format!("{scene}-{theme}: expected ‘{label}’ at {button:?}"));
        }
        let padding = presentation::tokens::RELATED;
        if x < left
            || y < top
            || x + w > left + width
            || y + h > top + height
            || h < 24.
            || w + 1. < f32::from(line.width) + 2. * padding
        {
            failures.push(format!(
                "{scene}-{theme}: ‘{label}’ clipped or wrapped: {button:?} in {pane:?}"
            ));
        }
        let ink = presentation::shell_palette(theme, false).current_ink;
        let full = Ink::measure(button, scale, ink, |col, row| {
            image.get_pixel_checked(col, row).map(|p| p.0)
        });
        if !full
            .as_ref()
            .is_ok_and(|i| (9.0..=16.0).contains(&i.height) && i.area >= f32::from(line.width))
        {
            failures.push(format!(
                "{scene}-{theme}: missing, clipped or wrapped ‘{label}’: {full:?}"
            ));
        }
        for (start, ch) in label.char_indices().filter(|(_, c)| !c.is_whitespace()) {
            let end = start + ch.len_utf8();
            let from = f32::from(line.x_for_index(start));
            let advance = f32::from(line.x_for_index(end)) - from;
            let visible = Ink::measure(
                [x + padding + from, y, advance, h],
                scale,
                ink,
                |col, row| image.get_pixel_checked(col, row).map(|p| p.0),
            );
            if !visible
                .as_ref()
                .is_ok_and(|i| (5.0..=16.0).contains(&i.height) && i.area >= advance)
            {
                failures.push(format!(
                    "{scene}-{theme}: ‘{ch}’ at byte {start} not legible in ‘{label}’: {visible:?}"
                ));
            }
        }
        let col = |x: f32| (x * scale).round() as usize * 4;
        let row = |y: f32| (y * scale).round() as usize;
        if left < 0.
            || top < 0.
            || width <= 0.
            || height <= 0.
            || col(left + width) > image.width() as usize * 4
            || row(top + height) > image.height() as usize
        {
            return Err(format!(
                "{scene}-{theme}: work pane outside image: {pane:?}"
            ));
        }
        Ok(image
            .as_raw()
            .chunks_exact(image.width() as usize * 4)
            .skip(row(top))
            .take(row(top + height) - row(top))
            .flat_map(|r| r[col(left)..col(left + width)].iter().copied())
            .collect())
    }

    fn work_scene(
        &self,
        cx: &mut gpui::AsyncApp,
        page: &ReviewPage,
        review: &Review,
        stage: WorkStage,
        failures: &mut Vec<String>,
    ) -> Result<(), String> {
        let (scene, label, decision) = match stage {
            WorkStage::Completed => ("07-completed-work", CURRENT, None),
            WorkStage::Corrected => ("09-corrected-work", PREVIOUS, None),
            WorkStage::Refreshed => ("09-refreshed-work", PREVIOUS, Some("confirm")),
            WorkStage::Reconfirmed => ("09-reconfirmed-work", PREVIOUS, Some("draft")),
        };
        let mut clean = review.clone();
        let item = &mut clean.conclusions[0];
        let diff = item.diff.take().ok_or("Missing legacy diff control")?;
        item.verification
            .take()
            .ok_or("Missing legacy verification control")?;
        let mut diff_only = clean.clone();
        diff_only.conclusions[0].diff = Some(diff);
        let previous = !matches!(stage, WorkStage::Completed);
        let scroll = self.update(cx, |d, _, _| {
            d.meeting
                .as_ref()
                .unwrap()
                .engineering_scroll(false)
                .clone()
        })?;
        let origin = scroll.offset();
        let [_, top, _, _] = probe("meeting-engineering-reading").ok_or("Missing reading pane")?;
        let [_, finding, _, _] = probe("meeting-engineering-finding-0").ok_or("Missing finding")?;
        let inset = presentation::tokens::RELATED + presentation::tokens::HAIRLINE;
        let y = (origin.y + px(top + inset - finding)).clamp(-scroll.max_offset().y, px(0.));
        scroll.set_offset(gpui::point(origin.x, y));
        for theme in ["dark", "light"] {
            self.theme(cx, theme)?;
            self.save(cx, scene)?;
            for id in ["confirm", "draft", "implement"] {
                let expected = decision == Some(id);
                let present = probe(&format!("meeting-engineering-{id}")).is_some();
                if present != expected {
                    failures.push(format!(
                        "{scene}-{theme}: expected {id} present={expected}, got {present}"
                    ));
                }
            }
            let reported = self.work_pixels(cx, label, scene, failures)?;
            self.project(cx, page, &diff_only)?;
            let changes = self.work_pixels(cx, label, scene, failures)?;
            self.project(cx, page, &clean)?;
            let empty = self.work_pixels(cx, label, scene, failures)?;
            if (changes == empty) != previous {
                failures.push(format!(
                    "{scene}-{theme}: only current work should display a diff"
                ));
            }
            if (reported == changes) != previous {
                failures.push(format!(
                    "{scene}-{theme}: only current work should display verification"
                ));
            }
            if theme == "light" && previous {
                self.open_work(cx, "ses_work")?;
            }
            self.project(cx, page, review)?;
        }
        scroll.set_offset(origin);
        self.draw(cx)?;
        if scroll.offset() != origin {
            return Err(format!("{scene}: inspecting linked work moved the reader"));
        }
        self.quiet(scene)
    }

    fn open_work(&self, cx: &mut gpui::AsyncApp, expected: &str) -> Result<(), String> {
        self.dispatch(cx, Event::OpenWork)?;
        if !matches!(self.source.actions.take().as_slice(),[Intent::SelectSession{session_id,revision:1}] if session_id==expected)
        {
            return Err(format!("Open work did not select exactly {expected}"));
        }
        Ok(())
    }

    fn thai(
        &self,
        cx: &mut gpui::AsyncApp,
        rem: f32,
        question_label: &str,
        moment_label: &str,
    ) -> Result<[[Ink; 2]; 2], String> {
        let mut capture = |theme: &'static str| -> Result<[Ink; 2], String> {
            self.theme(cx, theme)?;
            let question = self
                .capture(cx, question_label, Some(ThaiText::Question))?
                .ok_or("Missing question measurement")?;
            let (actual, native, scroll) = self.update(cx, |d, w, _| {
                (
                    f32::from(w.rem_size()),
                    d.inputs[QUESTION].field_size(),
                    d.meeting.as_ref().unwrap().engineering_scroll(true).clone(),
                )
            })?;
            if actual != rem {
                return Err(format!("Expected {rem}pt rem, got {actual}"));
            }
            if native != f64::from(rem) * 13. / 16. {
                return Err(format!(
                    "AppKit question font at {rem}pt rem measured {native}pt"
                ));
            }
            let origin = scroll.offset();
            scroll.scroll_to_bottom();
            let body = self
                .capture(cx, moment_label, Some(ThaiText::Body))?
                .ok_or("Missing moment measurement")?;
            scroll.set_offset(origin);
            self.draw(cx)?;
            if scroll.offset() != origin {
                return Err(format!(
                    "{theme} at {rem}pt: failed to restore the review after inspecting the Thai moment"
                ));
            }
            Ok([question, body])
        };
        Ok([capture("dark")?, capture("light")?])
    }

    fn offsets(&self, cx: &mut gpui::AsyncApp) -> Result<[f32; 2], String> {
        self.update(cx, |d, _, _| {
            [false, true]
                .map(|e| f32::from(d.meeting.as_ref().unwrap().engineering_scroll(e).offset().y))
        })
    }

    fn retained(
        &self,
        cx: &mut gpui::AsyncApp,
        focus: &FocusHandle,
        offsets: [f32; 2],
        stage: &str,
    ) -> Result<(), String> {
        let after = self.offsets(cx)?;
        let (focused, mounted, question, paths, selection, path_selection) =
            self.update(cx, |d, w, _| {
                (
                    focus.is_focused(w),
                    focus.is_rendered(w),
                    d.field_text(QUESTION) == ASK,
                    d.field_text(PATHS) == FILE,
                    d.inputs.get(QUESTION).map(Input::selection),
                    d.inputs.get(PATHS).map(Input::selection),
                )
            })?;
        let expected = question_selection();
        if !focused
            || !mounted
            || !question
            || !paths
            || selection != Some(expected)
            || path_selection != Some((1, 3))
            || after != offsets
        {
            return Err(format!(
                "{stage}: focused={focused} mounted={mounted} question={question} paths={paths}; UTF-16 selections {selection:?} / {path_selection:?} expected {expected:?} / (1, 3); offsets {offsets:?} -> {after:?}"
            ));
        }
        self.quiet(stage)
    }

    fn click(&self, cx: &mut gpui::AsyncApp, id: &str) -> Result<(), String> {
        let [x, y, w, h] = probe(id).ok_or_else(|| format!("{id} not rendered"))?;
        if x < 0.
            || y < 0.
            || w < 24.
            || h < 24.
            || x + w > f32::from(self.size.0) + 1.
            || y + h > f32::from(self.size.1) + 1.
        {
            return Err(format!("{id} clipped: {x},{y} {w}x{h}"));
        }
        cx.update_window(self.window.into(), |_, window, cx| {
            click_at(window, cx, x + w / 2., y + h / 2.)
        })
        .map_err(|e| e.to_string())
    }

    async fn click_refresh(&self, cx: &mut gpui::AsyncApp) -> Result<(), String> {
        self.click(cx, "meeting-engineering-refresh")?;
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while self.source.actions.borrow().is_empty() {
            if std::time::Instant::now() >= deadline {
                return Err("Clicking Refresh did not request the selected finding".into());
            }
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
        }
        Ok(())
    }

    async fn passive_controls(&self, cx: &mut gpui::AsyncApp) -> Result<(), String> {
        const DEVICE: &str = "meeting-engineering-device";
        let selected = |id: &str| probe(&format!("meeting-engineering-selected-{id}")).is_some();
        self.dispatch(cx, Event::Passive)?;
        self.themes(cx, "01-passive")?;
        if probe("meeting-engineering-screen").is_some()
            || ["remote", "mic", "google", "openai"]
                .into_iter()
                .any(selected)
            || !self.update(cx, |d, w, cx| {
                d.inputs.get(DEVICE).is_some_and(|input| {
                    input.text().is_empty() && input.focus_handle(cx).is_focused(w)
                })
            })?
        {
            return Err("Passive recording must start with an empty, focused device and no source or provider".into());
        }
        for (option, other) in [
            ("remote", "mic"),
            ("google", "openai"),
            ("mic", "remote"),
            ("openai", "google"),
        ] {
            self.click(cx, &format!("meeting-engineering-{option}"))?;
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !selected(option) {
                if std::time::Instant::now() >= deadline {
                    return Err(format!("Click did not select {option}"));
                }
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                self.draw(cx)?;
            }
            if selected(other) || probe("meeting-engineering-screen").is_some() {
                return Err(format!(
                    "Conflicting source or provider after selecting {option}"
                ));
            }
            self.quiet(option)?;
        }
        if !selected("mic") || !selected("openai") {
            return Err("Changing provider replaced the selected audio source".into());
        }
        self.dispatch(cx, Event::Track("screen"))?;
        if selected("remote") || selected("mic") || !selected("openai") {
            return Err(
                "Unsupported screen request substituted an audio source or changed provider".into(),
            );
        }
        self.dispatch(cx, Event::Back)?;
        self.dispatch(cx, Event::Import)?;
        if probe("meeting-engineering-recording").is_none() || probe(DEVICE).is_some() {
            return Err("Import failed to replace the passive controls".into());
        }
        self.dispatch(cx, Event::Back)?;
        self.quiet("passive recording and import cancellation")
    }

    async fn run(&self, cx: &mut gpui::AsyncApp) -> Result<(), String> {
        self.themes(cx, "01-history")?;
        for id in [
            "meeting-home-start",
            "meeting-engineering-history-0",
            "meeting-engineering-import",
            "meeting-engineering-passive",
        ] {
            probe(id).ok_or_else(|| format!("Missing {id}"))?;
        }
        self.passive_controls(cx).await?;
        self.dispatch(cx, Event::Open("m1".into()))?;
        let detail = ReviewPage::meeting("m1");
        self.expect(cx, Command::Page(detail.clone()), "meeting")?;
        let mut all = review(false)?;
        self.project(cx, &detail, &all)?;
        let focus = self.update(cx, |d, w, cx| {
            let (start, length) = question_selection();
            if !d.inputs[QUESTION].set_text(ASK)
                || !d.inputs[QUESTION].set_selection(start, length)
                || !d.inputs[PATHS].set_text(FILE)
                || !d.inputs[PATHS].set_selection(1, 3)
            {
                return Err("Could not set the private text and UTF-16 selections".to_owned());
            }
            let panel = d.meeting.as_ref().unwrap();
            let focus = panel.engineering_focus(false).unwrap().clone();
            w.focus(&focus, cx);
            Ok(focus)
        })??;
        self.retained(cx, &focus, [0., 0.], "setting the private fields")?;
        self.save(cx, "02-all-moments")?;
        self.retained(cx, &focus, [0., 0.], "initial render")?;
        cx.update_window(self.window.into(), |_, w, cx| {
            w.dispatch_keystroke(gpui::Keystroke::parse("pagedown").unwrap(), cx)
        })
        .map_err(|e| e.to_string())?;
        self.draw(cx)?;
        if self.offsets(cx)?[0] >= 0. {
            return Err("Page Down failed to scroll the focused reading pane".into());
        }
        let split = probe("meeting-engineering-split").is_some();
        if split {
            self.update(cx, |d, _, _| {
                d.meeting
                    .as_ref()
                    .unwrap()
                    .engineering_scroll(true)
                    .set_offset(gpui::point(px(0.), px(-73.)))
            })?;
            self.draw(cx)?;
        }
        let offsets = self.offsets(cx)?;
        if offsets[1] >= 0. || (offsets[0] == offsets[1]) == split {
            return Err(format!(
                "Reading and evidence pane offsets incorrect ({split}): {offsets:?}"
            ));
        }
        self.retained(cx, &focus, offsets, "before incoming evidence")?;
        let mut failures = Vec::new();
        let streaming_controls = review_controls(false)?;
        let mut last = all.moments.last().unwrap().clone();
        last.segment.id = "s19".into();
        last.segment.text = "เพิ่มข้อมูลจากผู้พูด · no automatic task".into();
        all.moments.push(last);
        self.project(cx, &detail, &all)?;
        self.retained(cx, &focus, offsets, "incoming evidence")?;
        check_controls(&streaming_controls, "incoming evidence", &mut failures)?;
        self.dispatch(cx, Event::Finding("f1".into()))?;
        let finding = ReviewPage {
            finding: Some("f1".into()),
            ..detail.clone()
        };
        self.expect(cx, Command::Page(finding.clone()), "finding")?;
        let mut selected = review(true)?;
        self.project(cx, &finding, &selected)?;
        let standard = self.thai(cx, 16., "03-cited-finding", "03-thai-16")?;
        for id in [
            "finding-0",
            "citation-0",
            "moment-0",
            "moment-1",
            "confirm",
            "correct-0",
            "frame-1",
        ] {
            probe(&format!("meeting-engineering-{id}")).ok_or_else(|| format!("Missing {id}"))?;
        }
        if split {
            let [x, _, w, _] = probe("meeting-engineering-reading").ok_or("No reading pane")?;
            let [right, _, _, _] =
                probe("meeting-engineering-evidence").ok_or("No evidence pane")?;
            if x + w > right + 1. {
                return Err("Reading and evidence panes overlap".into());
            }
        }
        self.update(cx, |_, w, _| w.set_rem_size(px(20.)))?;
        let enlarged = self.thai(cx, 20., "04-enlarged", "04-thai-20")?;
        for (theme, (before, after)) in ["dark", "light"]
            .into_iter()
            .zip(standard.into_iter().zip(enlarged))
        {
            for (label, (normal, large)) in ["question", "moment-2"]
                .into_iter()
                .zip(before.into_iter().zip(after))
            {
                if large.height < normal.height * 1.1 || large.area < normal.area * 1.2 {
                    failures.push(format!("{theme}: Thai {label} ink did not grow at 16→20pt rem: {normal:?} → {large:?}"));
                }
            }
        }
        self.update(cx, |_, w, _| w.set_rem_size(px(16.)))?;
        self.draw(cx)?;
        let controls = review_controls(true)?;
        let review_focus = self.update(cx, |d, _, _| {
            d.meeting
                .as_ref()
                .unwrap()
                .engineering_focus(false)
                .unwrap()
                .clone()
        })?;
        let review_offsets = self.offsets(cx)?;
        self.retained(cx, &review_focus, review_offsets, "before analysis")?;
        self.dispatch(cx, Event::Analyze)?;
        self.expect(cx,Command::Revise(json!({"action":"analyze","meeting_id":"m1","revision":"r3","text":ASK,"paths":[FILE],"session_id":"ses_carrier"})),"private analysis")?;
        self.save(cx, "05-analysis-pending")?;
        probe("meeting-engineering-cancel-analysis").ok_or("Cannot cancel analysis")?;
        check_controls(&controls, "pending", &mut failures)?;
        self.retained(cx, &review_focus, review_offsets, "pending")?;
        {
            let mut snapshot = self.source.fixture.state.borrow_mut();
            let view = &mut Arc::make_mut(&mut snapshot).meeting;
            view.busy = false;
            view.engineering.pending = None;
            view.engineering.revision = None;
            view.engineering.issue = Some(
                "Analysis not confirmed. Refresh the evidence before deciding what to do next."
                    .into(),
            );
        }
        self.save(cx, "06-not-confirmed")?;
        check_controls(&controls, "unconfirmed", &mut failures)?;
        self.retained(cx, &review_focus, review_offsets, "unconfirmed")?;
        self.dispatch(cx, Event::Confirm)?;
        self.quiet("unknown outcome")?;
        self.click_refresh(cx).await?;
        self.expect(cx, Command::Page(finding.clone()), "read-only recovery")?;
        self.save(cx, "06-refreshing")?;
        check_controls(&controls, "refreshing", &mut failures)?;
        self.project(cx, &finding, &selected)?;
        self.save(cx, "07-recovered")?;
        check_controls(&controls, "recovered", &mut failures)?;
        if self.offsets(cx)? != review_offsets {
            return Err("Recovery moved the reading or evidence scroll position".into());
        }
        for (event, action, revision) in [
            (Event::Confirm, "confirm", "f4"),
            (Event::Draft, "draft", "f5"),
            (Event::Implement, "implement", "f6"),
        ] {
            self.dispatch(cx, event)?;
            self.expect(cx,Command::Revise(json!({"action":action,"meeting_id":"m1","finding_id":"f1","revision":revision})),action)?;
            let item = &mut selected.conclusions[0];
            match action {
                "confirm" => {
                    item.finding.status = "confirmed".into();
                    item.revision = "f5".into();
                }
                "draft" => {
                    item.work_state = Some("draft".into());
                    item.work_session = Some("ses_work".into());
                    item.revision = "f6".into();
                }
                _ => {
                    item.work_state = Some("completed".into());
                    item.diff = Some("+ assert!(read_event(without_date).is_ok());".into());
                    item.verification = Some("cargo test optional_date · passed".into());
                }
            }
            self.project(cx, &finding, &selected)?;
            self.themes(cx, action)?;
        }
        self.work_scene(cx, &finding, &selected, WorkStage::Completed, &mut failures)?;
        self.dispatch(cx, Event::Implement)?;
        self.quiet("completed work")?;
        self.dispatch(cx, Event::OpenWork)?;
        if !matches!(self.source.actions.take().as_slice(),[Intent::SelectSession{session_id,revision:1}] if session_id=="ses_work")
        {
            return Err("Work did not open the exact linked Session".into());
        }
        self.update(cx, |_, window, cx| window.focus(&review_focus, cx))?;
        self.retained(
            cx,
            &review_focus,
            review_offsets,
            "opening correction from the reading pane",
        )?;
        self.dispatch(cx, Event::Correct("s1".into()))?;
        self.save(cx, "08-correct")?;
        self.update(cx, |d, _, _| {
            d.inputs["meeting-engineering-correction"].set_text(CORRECTED)
        })?;
        self.dispatch(cx, Event::Save)?;
        self.expect(cx,Command::Revise(json!({"action":"correct","meeting_id":"m1","segment_id":"s1","revision":"2","text":CORRECTED})),"correction")?;
        let m = &mut selected.moments[0];
        m.raw_text = Some(std::mem::replace(&mut m.segment.text, CORRECTED.into()));
        m.revision += 1;
        selected.conclusions[0].stale_reason =
            Some("The cited statement was corrected. Recheck the proposal.".into());
        selected.cards[0].revision = "r4".into();
        selected.conclusions[0].revision = "f7".into();
        selected.conclusions[0].work_state = Some("previous".into());
        Arc::make_mut(&mut self.source.fixture.state.borrow_mut())
            .meeting
            .engineering
            .completed = Some("correct".into());
        self.project(cx, &finding, &selected)?;
        self.save(cx, "09-stale")?;
        self.retained(cx, &review_focus, review_offsets, "correction saved")?;
        self.dispatch(cx, Event::Draft)?;
        self.quiet("stale evidence")?;
        selected.conclusions[0].finding.status = "unconfirmed".into();
        self.project(cx, &finding, &selected)?;
        self.open_work(cx, "ses_work")?;
        self.work_scene(cx, &finding, &selected, WorkStage::Corrected, &mut failures)?;
        self.retained(
            cx,
            &review_focus,
            review_offsets,
            "return from corrected work",
        )?;
        for event in [Event::Confirm, Event::Draft, Event::Implement] {
            self.dispatch(cx, event)?;
            self.quiet("corrected evidence needs fresh analysis")?;
        }
        self.dispatch(cx, Event::Refresh)?;
        self.expect(cx, Command::Page(finding.clone()), "refresh corrected task")?;
        selected.cards[0].revision = "r5".into();
        selected.sources[0].revision = "c02fea1".into();
        selected.sources[0].excerpt =
            Some("\"data_date\": { \"type\": [\"string\", \"null\"] }".into());
        let task = &mut selected.conclusions[0];
        task.kind = "task".into();
        task.revision = "f8".into();
        task.stale_reason = None;
        task.finding.text =
            "Check optional and null dates against the revised events contract.".into();
        task.acceptance = Some("Accept omitted and null data_date. Reject malformed dates.".into());
        task.citations.clone_from(&selected.sources);
        self.project(cx, &finding, &selected)?;
        self.work_scene(cx, &finding, &selected, WorkStage::Refreshed, &mut failures)?;
        self.open_work(cx, "ses_work")?;
        self.retained(
            cx,
            &review_focus,
            review_offsets,
            "return from refreshed work",
        )?;
        for event in [Event::Draft, Event::Implement] {
            self.dispatch(cx, event)?;
            self.quiet("revised task has not been confirmed")?;
        }
        self.dispatch(cx, Event::Confirm)?;
        self.expect(
            cx,
            Command::Revise(
                json!({"action":"confirm","meeting_id":"m1","finding_id":"f1","revision":"f8"}),
            ),
            "confirm revised task",
        )?;
        selected.conclusions[0].finding.status = "confirmed".into();
        selected.conclusions[0].revision = "f9".into();
        self.project(cx, &finding, &selected)?;
        self.work_scene(
            cx,
            &finding,
            &selected,
            WorkStage::Reconfirmed,
            &mut failures,
        )?;
        self.open_work(cx, "ses_work")?;
        self.retained(
            cx,
            &review_focus,
            review_offsets,
            "return from reconfirmed work",
        )?;
        self.dispatch(cx, Event::Implement)?;
        self.quiet("reconfirmed evidence without a fresh draft")?;
        self.dispatch(cx, Event::Draft)?;
        self.expect(
            cx,
            Command::Revise(
                json!({"action":"draft","meeting_id":"m1","finding_id":"f1","revision":"f9"}),
            ),
            "fresh draft after reconfirmation",
        )
        .map_err(|reason| format!("{reason}\n{}", failures.join("\n")))?;
        let fresh = &mut selected.conclusions[0];
        fresh.revision = "f10".into();
        fresh.work_state = Some("draft".into());
        fresh.work_session = Some("ses_fresh".into());
        fresh.diff = None;
        fresh.verification = None;
        selected.cards[0].unresolved = 0;
        self.project(cx, &finding, &selected)?;
        self.quiet("drafting must not start implementation")?;
        probe("meeting-engineering-implement")
            .ok_or("Fresh draft does not offer implementation")?;
        if probe("meeting-engineering-draft").is_some()
            || probe(&format!("{OPEN_WORK}={CURRENT}")).is_none()
        {
            return Err(
                "Fresh draft still offers Draft or failed to replace the previous link".into(),
            );
        }
        self.open_work(cx, "ses_fresh")?;
        self.retained(cx, &review_focus, review_offsets, "return from new draft")?;
        self.dispatch(cx, Event::Back)?;
        self.expect(cx, Command::Page(detail.clone()), "return to all moments")?;
        self.project(cx, &detail, &all)?;
        self.draw(cx)?;
        self.retained(cx, &focus, offsets, "Back")?;
        self.save(cx, "10-restored")?;
        self.dispatch(cx, Event::Back)?;
        if self.update(cx, |d, _, _| d.meeting.as_ref().unwrap().engineering_open())? {
            return Err("Back did not restore history".into());
        }
        self.save(cx, "11-history")?;
        if !failures.is_empty() {
            return Err(failures.join("\n"));
        }
        println!(
            "Engineering Meetings: synthetic application, real GPUI, reduced motion, both themes, keyboard and click, recovery and private draft preserved; initial and restored offsets {offsets:?}."
        );
        Ok(())
    }
}

pub fn engineering_journey(output: PathBuf, viewport: Option<&str>) -> Result<(), String> {
    let (width, height) = match viewport {
        None => (1363, 936),
        Some("375x812") => (375, 812),
        Some(value) => parse_viewport(value)?,
    };
    let mut state = Scene::MeetingSetup.state();
    let row = pages::rows()
        .into_iter()
        .find(|s| s.id == "ses_carrier")
        .ok_or("Missing project Session")?;
    state.chat.selected_session = Some(row.id.clone());
    state.chat.session = Some(row);
    state.chat.revert = Read::Ready(ui::AtRevision {
        revision: 1,
        value: None,
    });
    let caps = state
        .meeting
        .capabilities
        .as_mut()
        .ok_or("Missing test capabilities")?;
    caps.default_profile = Some("Workspace".into());
    caps.default_model = Some("gemini-4-live-translate".into());
    let detail = review(false)?;
    state.meeting.recents = vec![detail.cards[0].meeting.clone()];
    state.meeting.engineering = Engineering {
        enabled: true,
        revision: Some(1),
        history: Some(Arc::new(Review {
            cards: detail.cards,
            project: detail.project,
            ..Default::default()
        })),
        ..Default::default()
    };
    let source = Rc::new(Source {
        fixture: Fixture::new(state),
        actions: RefCell::default(),
    });
    fs::create_dir_all(&output).map_err(|e| e.to_string())?;
    if fs::read_dir(&output)
        .map_err(|e| e.to_string())?
        .next()
        .is_some()
    {
        return Err("Use an empty directory for the engineering journey".into());
    }
    let outcome = Rc::new(RefCell::new(Err("Engineering journey exited early".into())));
    let result = outcome.clone();
    offscreen::run(outcome.clone(), move |cx| {
        GEOMETRY.with(|g| *g.borrow_mut() = Some(BTreeMap::new()));
        MIRROR_COMPOSER.set(true);
        cx.set_reduce_motion(true);
        shell::fix_clock(HOME_HOUR, HOME_NOW);
        let viewport = size(px(f32::from(width)), px(f32::from(height)));
        let bounds = Bounds::centered(None, viewport, cx);
        let app = source.clone();
        let layout = output.join("fixture-preferences/layout.json");
        let window = cx.open_window(scene_window(bounds), move |window, cx| {
            cx.new(|cx| {
                window.resize(viewport);
                crate::fonts::register(cx.text_system()).expect("fixture fonts");
                let panel = meeting::Panel::new(Some(app.snapshot().meeting.directory.clone()));
                let mut desktop = Desktop::new_window(app, layout, Some(panel), window, cx)
                    .expect("engineering meeting fixture");
                desktop.appearance.animations = true;
                desktop.companion.state.open = false;
                desktop.draft.edit(DRAFT.into());
                desktop.draft_sync = true;
                desktop.update_inputs();
                desktop.open_meeting_screen(23, window, cx);
                Root(Some(desktop))
            })
        });
        match window {
            Ok(window) => cx
                .spawn(async move |cx| {
                    let journey = Journey {
                        window,
                        source,
                        output,
                        size: (width, height),
                    };
                    *result.borrow_mut() = journey.run(cx).await;
                    cx.update(|cx| cx.quit());
                })
                .detach(),
            Err(e) => {
                *result.borrow_mut() = Err(e.to_string());
                cx.quit();
            }
        }
    });
    outcome.replace(Ok(()))
}
