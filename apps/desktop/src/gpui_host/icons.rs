use gpui::{Pixels, canvas as drawing, point, prelude::*, px, rgb};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Icon {
    Folder,
    Search,
    People,
    Plus,
    Close,
    Moon,
    Sun,
    Chat,
    MessagesSquare,
    MessageSquare,
    Lines,
    Sessions,
    Changes,
    Inspector,
    Gauge,
    Sliders,
    Refresh,
    Clip,
    Microphone,
    Hand,
    Pin,
    ThumbUp,
    ThumbDown,
    Copy,
    Undo,
    Eraser,
    Trash,
    File,
    Edit,
    ArrowUp,
    Stop,
    Check,
    Grid,
    Bot,
    Terminal,
    PieChart,
    Chart,
    Activity,
    PanelsTopLeft,
    UserRound,
    UsersRound,
    Monitor,
    Radio,
    Command,
    FolderOpen,
    Send,
    Goal,
    Map,
    Layers,
    FolderGit,
    FolderKanban,
    Briefcase,
    ListChecks,
    Help,
    Eye,
    Clock,
    GitCompare,
    Image,
    Cube,
    Cpu,
    CloudOff,
    Globe,
    Download,
    Languages,
    EarOff,
    Pointer,
    ChevronRight,
}

fn circle(path: &mut gpui::PathBuilder, origin: gpui::Point<Pixels>, x: f32, y: f32, radius: f32) {
    let at = |x, y| origin + point(px(x), px(y));
    let radii = point(px(radius), px(radius));
    path.move_to(at(x + radius, y));
    path.arc_to(radii, px(0.), true, true, at(x - radius, y));
    path.arc_to(radii, px(0.), true, true, at(x + radius, y));
}

pub(crate) fn icon(icon: Icon, dimension: f32, color: u32) -> impl IntoElement {
    drawing(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let origin = bounds.origin;
            let scale = dimension / 16.;
            let p = |x: f32, y: f32| origin + point(px(x * scale), px(y * scale));
            let radii = |r: f32| point(px(r * scale), px(r * scale));
            let q = |x: f32, y: f32| p(x * 2. / 3., y * 2. / 3.);
            let arc = |r: f32| radii(r * 2. / 3.);
            let mut path = gpui::PathBuilder::stroke(px(1.4 * scale.max(0.75)));
            match icon {
                Icon::Folder => {
                    path.move_to(p(1.5, 3.5));
                    path.line_to(p(6.2, 3.5));
                    path.line_to(p(7.8, 5.2));
                    path.line_to(p(14.5, 5.2));
                    path.line_to(p(14.5, 12.8));
                    path.line_to(p(1.5, 12.8));
                    path.close();
                }
                Icon::Search => {
                    let (cx, cy, r) = (7., 7., 4.6);
                    path.move_to(p(cx + r, cy));
                    path.arc_to(radii(r), px(0.), true, true, p(cx - r, cy));
                    path.arc_to(radii(r), px(0.), true, true, p(cx + r, cy));
                    path.move_to(p(10.4, 10.4));
                    path.line_to(p(14., 14.));
                }
                Icon::People => {
                    circle(&mut path, origin, 6. * scale, 5.5 * scale, 2.2 * scale);
                    path.move_to(p(1.8, 13.5));
                    path.arc_to(radii(4.2), px(0.), false, true, p(10.2, 13.5));
                    path.move_to(p(10.4, 3.6));
                    path.arc_to(radii(2.2), px(0.), false, true, p(10.4, 8.));
                    path.move_to(p(11.5, 9.8));
                    path.arc_to(radii(3.2), px(0.), false, true, p(14.4, 13.));
                }
                Icon::Plus => {
                    path.move_to(p(8., 3.));
                    path.line_to(p(8., 13.));
                    path.move_to(p(3., 8.));
                    path.line_to(p(13., 8.));
                }
                Icon::Eraser => {
                    path.move_to(p(6., 13.));
                    path.line_to(p(2.5, 9.5));
                    path.line_to(p(9.5, 2.5));
                    path.line_to(p(13.5, 6.5));
                    path.line_to(p(7., 13.));
                    path.line_to(p(6., 13.));
                    path.move_to(p(5.5, 6.5));
                    path.line_to(p(9.5, 10.5));
                    path.move_to(p(7., 13.));
                    path.line_to(p(14., 13.));
                }
                Icon::Close => {
                    path.move_to(p(3.5, 3.5));
                    path.line_to(p(12.5, 12.5));
                    path.move_to(p(12.5, 3.5));
                    path.line_to(p(3.5, 12.5));
                }
                Icon::Moon => {
                    path.move_to(p(12.8, 9.6));
                    path.arc_to(radii(5.2), px(0.), true, true, p(6.4, 3.2));
                    path.arc_to(radii(4.2), px(0.), false, false, p(12.8, 9.6));
                }
                Icon::Sun => {
                    circle(&mut path, origin, 8. * scale, 8. * scale, 2.8 * scale);
                    for (x1, y1, x2, y2) in [
                        (8., 1.5, 8., 3.),
                        (8., 13., 8., 14.5),
                        (1.5, 8., 3., 8.),
                        (13., 8., 14.5, 8.),
                    ] {
                        path.move_to(p(x1, y1));
                        path.line_to(p(x2, y2));
                    }
                }
                Icon::Chat => {
                    path.move_to(p(2., 3.));
                    path.line_to(p(14., 3.));
                    path.line_to(p(14., 11.));
                    path.line_to(p(7., 11.));
                    path.line_to(p(4., 13.5));
                    path.line_to(p(4., 11.));
                    path.line_to(p(2., 11.));
                    path.close();
                }
                Icon::MessagesSquare | Icon::MessageSquare => {
                    let stacked = icon == Icon::MessagesSquare;
                    let (right, top, bottom) = if stacked {
                        (16., 2., 12.)
                    } else {
                        (22., 3., 19.)
                    };
                    let at = |x: f32, y: f32| p(x * 2. / 3., y * 2. / 3.);
                    let corner = radii(4. / 3.);
                    path = gpui::PathBuilder::stroke(px(1.85 * dimension / 24.));
                    path.move_to(at(right, bottom - 2.));
                    path.arc_to(corner, px(0.), false, true, at(right - 2., bottom));
                    path.line_to(at(6.83, bottom));
                    path.arc_to(corner, px(0.), false, false, at(5.41, bottom + 0.59));
                    path.line_to(at(3.21, bottom + 2.79));
                    path.arc_to(radii(0.473), px(0.), false, true, at(2., bottom + 2.29));
                    path.line_to(at(2., top + 2.));
                    path.arc_to(corner, px(0.), false, true, at(4., top));
                    path.line_to(at(right - 2., top));
                    path.arc_to(corner, px(0.), false, true, at(right, top + 2.));
                    path.close();
                    if stacked {
                        path.move_to(at(20., 9.));
                        path.arc_to(corner, px(0.), false, true, at(22., 11.));
                        path.line_to(at(22., 21.29));
                        path.arc_to(radii(0.473), px(0.), false, true, at(20.79, 21.79));
                        path.line_to(at(18.59, 19.59));
                        path.arc_to(corner, px(0.), false, false, at(17.17, 19.));
                        path.line_to(at(10., 19.));
                        path.arc_to(corner, px(0.), false, true, at(8., 17.));
                        path.line_to(at(8., 16.));
                    }
                }
                Icon::Lines => {
                    for y in [4., 8., 12.] {
                        path.move_to(p(2.5, y));
                        path.line_to(p(if y == 12. { 9. } else { 13.5 }, y));
                    }
                }
                Icon::Sessions => {
                    for y in [3., 8., 13.] {
                        path.move_to(p(1., y));
                        path.line_to(p(3., y));
                        path.move_to(p(5., y));
                        path.line_to(p(15., y));
                    }
                }
                Icon::Changes => {
                    path.move_to(p(1., 5.));
                    path.line_to(p(9., 5.));
                    path.move_to(p(5., 1.));
                    path.line_to(p(5., 9.));
                    path.move_to(p(7., 12.));
                    path.line_to(p(15., 12.));
                }
                Icon::Inspector => {
                    circle(&mut path, origin, 8. * scale, 8. * scale, 6.5 * scale);
                    path.move_to(p(8., 4.));
                    path.line_to(p(8., 5.5));
                    path.move_to(p(8., 7.));
                    path.line_to(p(8., 12.));
                }
                Icon::Gauge => {
                    path.move_to(p(2., 12.));
                    path.arc_to(radii(6.), px(0.), true, true, p(14., 12.));
                    path.move_to(p(8., 11.));
                    path.line_to(p(11., 6.));
                }
                Icon::Sliders => {
                    for (y, knob) in [(4., 10.), (8., 5.), (12., 11.)] {
                        path.move_to(p(2., y));
                        path.line_to(p(14., y));
                        path.move_to(p(knob, y - 1.8));
                        path.line_to(p(knob, y + 1.8));
                    }
                }
                Icon::Refresh => {
                    path.move_to(p(13., 8.));
                    path.arc_to(radii(5.), px(0.), true, true, p(8., 3.));
                    path.move_to(p(8., 0.8));
                    path.line_to(p(10.6, 3.));
                    path.line_to(p(8., 5.2));
                }
                Icon::Pin => {
                    path.move_to(p(5.5, 2.));
                    path.line_to(p(10.5, 2.));
                    path.line_to(p(10., 6.5));
                    path.line_to(p(12., 9.));
                    path.line_to(p(4., 9.));
                    path.line_to(p(6., 6.5));
                    path.close();
                    path.move_to(p(8., 9.));
                    path.line_to(p(8., 14.5));
                }
                Icon::ThumbUp | Icon::ThumbDown => {
                    let y = |value: f32| {
                        if icon == Icon::ThumbUp {
                            value
                        } else {
                            16. - value
                        }
                    };
                    path.move_to(p(2., y(7.)));
                    path.line_to(p(4.5, y(7.)));
                    path.line_to(p(4.5, y(14.)));
                    path.line_to(p(2., y(14.)));
                    path.close();
                    path.move_to(p(4.5, y(7.)));
                    path.line_to(p(7., y(2.)));
                    path.line_to(p(8.5, y(2.6)));
                    path.line_to(p(8.5, y(6.)));
                    path.line_to(p(12.6, y(6.)));
                    path.line_to(p(13.8, y(7.3)));
                    path.line_to(p(12.8, y(13.)));
                    path.line_to(p(11.5, y(14.)));
                    path.line_to(p(4.5, y(14.)));
                }
                Icon::Copy => {
                    path.move_to(p(5.5, 5.5));
                    path.line_to(p(13.5, 5.5));
                    path.line_to(p(13.5, 14.));
                    path.line_to(p(5.5, 14.));
                    path.close();
                    path.move_to(p(3., 11.));
                    path.line_to(p(2.5, 11.));
                    path.line_to(p(2.5, 2.));
                    path.line_to(p(10.5, 2.));
                    path.line_to(p(10.5, 3.));
                }
                Icon::Undo => {
                    path.move_to(p(5.5, 2.5));
                    path.line_to(p(2.5, 5.5));
                    path.line_to(p(5.5, 8.5));
                    path.move_to(p(2.5, 5.5));
                    path.line_to(p(9.5, 5.5));
                    path.arc_to(radii(4.), px(0.), false, true, p(9.5, 13.5));
                    path.line_to(p(5., 13.5));
                }
                Icon::Trash => {
                    path.move_to(p(2.5, 4.5));
                    path.line_to(p(13.5, 4.5));
                    path.move_to(p(6., 4.5));
                    path.line_to(p(6., 2.5));
                    path.line_to(p(10., 2.5));
                    path.line_to(p(10., 4.5));
                    path.move_to(p(4., 4.5));
                    path.line_to(p(4.75, 13.5));
                    path.line_to(p(11.25, 13.5));
                    path.line_to(p(12., 4.5));
                    path.move_to(p(6.75, 7.));
                    path.line_to(p(6.75, 11.));
                    path.move_to(p(9.25, 7.));
                    path.line_to(p(9.25, 11.));
                }
                Icon::File => {
                    path.move_to(p(4., 1.5));
                    path.line_to(p(9.5, 1.5));
                    path.line_to(p(12.5, 4.5));
                    path.line_to(p(12.5, 14.5));
                    path.line_to(p(4., 14.5));
                    path.close();
                    path.move_to(p(9.5, 1.5));
                    path.line_to(p(9.5, 4.5));
                    path.line_to(p(12.5, 4.5));
                    path.move_to(p(6., 8.));
                    path.line_to(p(10.5, 8.));
                    path.move_to(p(6., 11.));
                    path.line_to(p(10.5, 11.));
                }
                Icon::Edit => {
                    path.move_to(p(10.5, 2.5));
                    path.line_to(p(13.5, 5.5));
                    path.line_to(p(5.5, 13.5));
                    path.line_to(p(2.5, 13.5));
                    path.line_to(p(2.5, 10.5));
                    path.close();
                    path.move_to(p(8.5, 4.5));
                    path.line_to(p(11.5, 7.5));
                }
                Icon::ArrowUp => {
                    path.move_to(p(8., 13.5));
                    path.line_to(p(8., 2.5));
                    path.move_to(p(3.5, 7.));
                    path.line_to(p(8., 2.5));
                    path.line_to(p(12.5, 7.));
                }
                Icon::Stop => {
                    path.move_to(p(4., 4.));
                    path.line_to(p(12., 4.));
                    path.line_to(p(12., 12.));
                    path.line_to(p(4., 12.));
                    path.close();
                }
                Icon::Check => {
                    path.move_to(p(3., 8.5));
                    path.line_to(p(6.5, 12.));
                    path.line_to(p(13., 4.5));
                }
                Icon::Grid => {
                    for (x, y) in [(2.5, 2.5), (9., 2.5), (2.5, 9.), (9., 9.)] {
                        path.move_to(p(x, y));
                        path.line_to(p(x + 4.5, y));
                        path.line_to(p(x + 4.5, y + 4.5));
                        path.line_to(p(x, y + 4.5));
                        path.close();
                    }
                }
                Icon::Bot => {
                    path.move_to(p(8., 2.));
                    path.line_to(p(8., 4.8));
                    path.move_to(p(3.2, 4.8));
                    path.line_to(p(12.8, 4.8));
                    path.line_to(p(12.8, 12.6));
                    path.line_to(p(3.2, 12.6));
                    path.close();
                    path.move_to(p(1.5, 8.7));
                    path.line_to(p(3.2, 8.7));
                    path.move_to(p(12.8, 8.7));
                    path.line_to(p(14.5, 8.7));
                    path.move_to(p(6., 8.4));
                    path.line_to(p(6., 9.6));
                    path.move_to(p(10., 8.4));
                    path.line_to(p(10., 9.6));
                }
                Icon::Terminal => {
                    path.move_to(p(2.5, 4.5));
                    path.line_to(p(6.8, 8.2));
                    path.line_to(p(2.5, 11.9));
                    path.move_to(p(8.2, 12.));
                    path.line_to(p(13.5, 12.));
                }
                Icon::PieChart => {
                    circle(&mut path, origin, 8. * scale, 8. * scale, 5.8 * scale);
                    path.move_to(p(8., 2.2));
                    path.line_to(p(8., 8.));
                    path.line_to(p(13.8, 8.));
                }
                Icon::Chart => {
                    path.move_to(p(2.5, 2.5));
                    path.line_to(p(2.5, 13.5));
                    path.line_to(p(13.8, 13.5));
                    path.move_to(p(5.8, 13.5));
                    path.line_to(p(5.8, 9.2));
                    path.move_to(p(9.2, 13.5));
                    path.line_to(p(9.2, 6.2));
                    path.move_to(p(12.6, 13.5));
                    path.line_to(p(12.6, 4.2));
                }
                Icon::Activity => {
                    path.move_to(p(1.5, 8.));
                    path.line_to(p(4.4, 8.));
                    path.line_to(p(6.4, 3.));
                    path.line_to(p(9.4, 13.));
                    path.line_to(p(11.4, 8.));
                    path.line_to(p(14.5, 8.));
                }
                Icon::Clip => {
                    path.move_to(p(11.5, 6.));
                    path.line_to(p(7., 10.5));
                    path.arc_to(radii(1.2), px(0.), false, true, p(5.3, 8.8));
                    path.line_to(p(9.8, 4.3));
                    path.arc_to(radii(2.2), px(0.), false, true, p(13., 7.5));
                    path.line_to(p(8., 12.5));
                    path.arc_to(radii(3.2), px(0.), false, true, p(3.5, 8.));
                    path.line_to(p(8., 3.5));
                }
                Icon::PanelsTopLeft => {
                    path.move_to(q(3.0, 3.0));
                    path.line_to(q(21.0, 3.0));
                    path.line_to(q(21.0, 21.0));
                    path.line_to(q(3.0, 21.0));
                    path.close();
                    path.move_to(q(3.0, 9.0));
                    path.line_to(q(21.0, 9.0));
                    path.move_to(q(9.0, 21.0));
                    path.line_to(q(9.0, 9.0));
                }
                Icon::UserRound => {
                    path.move_to(q(17.0, 8.0));
                    path.arc_to(arc(5.0), px(0.), true, true, q(7.0, 8.0));
                    path.arc_to(arc(5.0), px(0.), true, true, q(17.0, 8.0));
                    path.move_to(q(20.0, 21.0));
                    path.arc_to(arc(8.0), px(0.), false, false, q(4.0, 21.0));
                }
                Icon::UsersRound => {
                    path.move_to(q(15.0, 8.0));
                    path.arc_to(arc(5.0), px(0.), true, true, q(5.0, 8.0));
                    path.arc_to(arc(5.0), px(0.), true, true, q(15.0, 8.0));
                    path.move_to(q(18.0, 21.0));
                    path.arc_to(arc(8.0), px(0.), false, false, q(2.0, 21.0));
                    path.move_to(q(17.5, 3.7));
                    path.arc_to(arc(5.0), px(0.), false, true, q(18.0, 12.0));
                    path.arc_to(arc(9.0), px(0.), false, true, q(22.0, 20.0));
                }
                Icon::Monitor => {
                    path.move_to(q(2.0, 3.0));
                    path.line_to(q(22.0, 3.0));
                    path.line_to(q(22.0, 17.0));
                    path.line_to(q(2.0, 17.0));
                    path.close();
                    path.move_to(q(8.0, 21.0));
                    path.line_to(q(16.0, 21.0));
                    path.move_to(q(12.0, 17.0));
                    path.line_to(q(12.0, 21.0));
                }
                Icon::Radio => {
                    path.move_to(q(14.0, 12.0));
                    path.arc_to(arc(2.0), px(0.), true, true, q(10.0, 12.0));
                    path.arc_to(arc(2.0), px(0.), true, true, q(14.0, 12.0));
                    path.move_to(q(16.25, 7.76));
                    path.arc_to(arc(6.0), px(0.), false, true, q(16.25, 16.24));
                    path.move_to(q(19.08, 4.93));
                    path.arc_to(arc(10.0), px(0.), false, true, q(19.08, 19.07));
                    path.move_to(q(4.93, 19.07));
                    path.arc_to(arc(10.0), px(0.), false, true, q(4.93, 4.93));
                    path.move_to(q(7.75, 16.24));
                    path.arc_to(arc(6.0), px(0.), false, true, q(7.75, 7.76));
                }
                Icon::Command => {
                    path.move_to(q(15.0, 6.0));
                    path.line_to(q(15.0, 18.0));
                    path.arc_to(arc(3.0), px(0.), true, false, q(18.0, 15.0));
                    path.line_to(q(6.0, 15.0));
                    path.arc_to(arc(3.0), px(0.), true, false, q(9.0, 18.0));
                    path.line_to(q(9.0, 6.0));
                    path.arc_to(arc(3.0), px(0.), true, false, q(6.0, 9.0));
                    path.line_to(q(18.0, 9.0));
                    path.arc_to(arc(3.0), px(0.), true, false, q(15.0, 6.0));
                }
                Icon::FolderOpen => {
                    path.move_to(q(6.0, 14.0));
                    path.line_to(q(7.5, 11.0));
                    path.line_to(q(9.2, 10.0));
                    path.line_to(q(22.0, 10.0));
                    path.line_to(q(20.0, 20.0));
                    path.line_to(q(3.0, 20.0));
                    path.line_to(q(2.0, 18.0));
                    path.line_to(q(2.0, 4.0));
                    path.line_to(q(3.0, 3.0));
                    path.line_to(q(8.0, 3.0));
                    path.line_to(q(10.5, 6.0));
                    path.line_to(q(20.0, 6.0));
                    path.line_to(q(20.0, 10.0));
                }
                Icon::Send => {
                    path.move_to(q(22.0, 2.0));
                    path.line_to(q(15.0, 22.0));
                    path.line_to(q(11.0, 13.0));
                    path.line_to(q(2.0, 9.0));
                    path.close();
                    path.move_to(q(22.0, 2.0));
                    path.line_to(q(11.0, 13.0));
                }
                Icon::Goal => {
                    path.move_to(q(12.0, 13.0));
                    path.line_to(q(12.0, 2.0));
                    path.line_to(q(20.0, 6.0));
                    path.line_to(q(12.0, 10.0));
                    path.move_to(q(20.56, 10.22));
                    path.arc_to(arc(9.0), px(0.), true, true, q(8.01, 4.93));
                    path.move_to(q(8.0, 10.0));
                    path.arc_to(arc(5.0), px(0.), true, false, q(16.9, 12.02));
                }
                Icon::Map => {
                    path.move_to(q(3.0, 6.0));
                    path.line_to(q(9.0, 3.0));
                    path.line_to(q(15.0, 6.0));
                    path.line_to(q(21.0, 3.0));
                    path.line_to(q(21.0, 18.0));
                    path.line_to(q(15.0, 21.0));
                    path.line_to(q(9.0, 18.0));
                    path.line_to(q(3.0, 21.0));
                    path.close();
                    path.move_to(q(9.0, 3.0));
                    path.line_to(q(9.0, 18.0));
                    path.move_to(q(15.0, 6.0));
                    path.line_to(q(15.0, 21.0));
                }
                Icon::Layers => {
                    path.move_to(q(12.0, 2.0));
                    path.line_to(q(22.0, 7.0));
                    path.line_to(q(12.0, 12.0));
                    path.line_to(q(2.0, 7.0));
                    path.close();
                    path.move_to(q(2.0, 12.0));
                    path.line_to(q(12.0, 17.0));
                    path.line_to(q(22.0, 12.0));
                    path.move_to(q(2.0, 17.0));
                    path.line_to(q(12.0, 22.0));
                    path.line_to(q(22.0, 17.0));
                }
                Icon::FolderGit => {
                    path.move_to(q(9.0, 20.0));
                    path.line_to(q(2.0, 20.0));
                    path.line_to(q(2.0, 3.0));
                    path.line_to(q(8.0, 3.0));
                    path.line_to(q(10.5, 6.0));
                    path.line_to(q(22.0, 6.0));
                    path.line_to(q(22.0, 11.0));
                    path.move_to(q(15.0, 12.0));
                    path.arc_to(arc(2.0), px(0.), true, true, q(11.0, 12.0));
                    path.arc_to(arc(2.0), px(0.), true, true, q(15.0, 12.0));
                    path.move_to(q(22.0, 19.0));
                    path.arc_to(arc(2.0), px(0.), true, true, q(18.0, 19.0));
                    path.arc_to(arc(2.0), px(0.), true, true, q(22.0, 19.0));
                    path.move_to(q(18.0, 19.0));
                    path.arc_to(arc(5.0), px(0.), false, true, q(13.0, 14.0));
                    path.line_to(q(13.0, 22.0));
                }
                Icon::FolderKanban => {
                    path.move_to(q(2.0, 3.0));
                    path.line_to(q(8.0, 3.0));
                    path.line_to(q(10.5, 6.0));
                    path.line_to(q(22.0, 6.0));
                    path.line_to(q(22.0, 20.0));
                    path.line_to(q(2.0, 20.0));
                    path.close();
                    path.move_to(q(8.0, 10.0));
                    path.line_to(q(8.0, 14.0));
                    path.move_to(q(12.0, 10.0));
                    path.line_to(q(12.0, 12.0));
                    path.move_to(q(16.0, 10.0));
                    path.line_to(q(16.0, 16.0));
                }
                Icon::Briefcase => {
                    path.move_to(q(2.0, 6.0));
                    path.line_to(q(22.0, 6.0));
                    path.line_to(q(22.0, 20.0));
                    path.line_to(q(2.0, 20.0));
                    path.close();
                    path.move_to(q(8.0, 20.0));
                    path.line_to(q(8.0, 4.0));
                    path.line_to(q(16.0, 4.0));
                    path.line_to(q(16.0, 20.0));
                }
                Icon::ListChecks => {
                    path.move_to(q(13.0, 5.0));
                    path.line_to(q(21.0, 5.0));
                    path.move_to(q(13.0, 12.0));
                    path.line_to(q(21.0, 12.0));
                    path.move_to(q(13.0, 19.0));
                    path.line_to(q(21.0, 19.0));
                    path.move_to(q(3.0, 7.0));
                    path.line_to(q(5.0, 9.0));
                    path.line_to(q(9.0, 5.0));
                    path.move_to(q(3.0, 17.0));
                    path.line_to(q(5.0, 19.0));
                    path.line_to(q(9.0, 15.0));
                }
                Icon::Help => {
                    path.move_to(q(22.0, 12.0));
                    path.arc_to(arc(10.0), px(0.), true, true, q(2.0, 12.0));
                    path.arc_to(arc(10.0), px(0.), true, true, q(22.0, 12.0));
                    path.move_to(q(9.1, 9.0));
                    path.arc_to(arc(3.0), px(0.), false, true, q(14.9, 10.0));
                    path.line_to(q(12.0, 13.0));
                    path.move_to(q(12.0, 16.5));
                    path.line_to(q(12.0, 17.5));
                }
                Icon::Eye => {
                    path.move_to(q(2.0, 12.0));
                    path.arc_to(arc(11.0), px(0.), false, true, q(22.0, 12.0));
                    path.arc_to(arc(11.0), px(0.), false, true, q(2.0, 12.0));
                    path.move_to(q(15.0, 12.0));
                    path.arc_to(arc(3.0), px(0.), true, true, q(9.0, 12.0));
                    path.arc_to(arc(3.0), px(0.), true, true, q(15.0, 12.0));
                }
                Icon::Clock => {
                    path.move_to(q(22.0, 12.0));
                    path.arc_to(arc(10.0), px(0.), true, true, q(2.0, 12.0));
                    path.arc_to(arc(10.0), px(0.), true, true, q(22.0, 12.0));
                    path.move_to(q(12.0, 6.0));
                    path.line_to(q(12.0, 12.0));
                    path.line_to(q(16.0, 14.0));
                }
                Icon::GitCompare => {
                    path.move_to(q(8.0, 6.0));
                    path.arc_to(arc(3.0), px(0.), true, true, q(2.0, 6.0));
                    path.arc_to(arc(3.0), px(0.), true, true, q(8.0, 6.0));
                    path.move_to(q(22.0, 18.0));
                    path.arc_to(arc(3.0), px(0.), true, true, q(16.0, 18.0));
                    path.arc_to(arc(3.0), px(0.), true, true, q(22.0, 18.0));
                    path.move_to(q(12.0, 6.0));
                    path.line_to(q(19.0, 6.0));
                    path.line_to(q(19.0, 15.0));
                    path.move_to(q(12.0, 18.0));
                    path.line_to(q(5.0, 18.0));
                    path.line_to(q(5.0, 9.0));
                    path.move_to(q(15.0, 3.0));
                    path.line_to(q(12.0, 6.0));
                    path.line_to(q(15.0, 9.0));
                    path.move_to(q(9.0, 15.0));
                    path.line_to(q(12.0, 18.0));
                    path.line_to(q(9.0, 21.0));
                }
                Icon::Image => {
                    path.move_to(q(3.0, 3.0));
                    path.line_to(q(21.0, 3.0));
                    path.line_to(q(21.0, 21.0));
                    path.line_to(q(3.0, 21.0));
                    path.close();
                    path.move_to(q(11.0, 9.0));
                    path.arc_to(arc(2.0), px(0.), true, true, q(7.0, 9.0));
                    path.arc_to(arc(2.0), px(0.), true, true, q(11.0, 9.0));
                    path.move_to(q(21.0, 15.0));
                    path.line_to(q(16.0, 10.0));
                    path.line_to(q(5.0, 21.0));
                }
                Icon::Cube => {
                    path.move_to(q(12.0, 2.0));
                    path.line_to(q(21.0, 7.0));
                    path.line_to(q(21.0, 17.0));
                    path.line_to(q(12.0, 22.0));
                    path.line_to(q(3.0, 17.0));
                    path.line_to(q(3.0, 7.0));
                    path.close();
                    path.move_to(q(3.0, 7.0));
                    path.line_to(q(12.0, 12.0));
                    path.line_to(q(21.0, 7.0));
                    path.move_to(q(12.0, 12.0));
                    path.line_to(q(12.0, 22.0));
                }
                Icon::Cpu => {
                    path.move_to(q(5.0, 5.0));
                    path.line_to(q(19.0, 5.0));
                    path.line_to(q(19.0, 19.0));
                    path.line_to(q(5.0, 19.0));
                    path.close();
                    path.move_to(q(9.0, 9.0));
                    path.line_to(q(15.0, 9.0));
                    path.line_to(q(15.0, 15.0));
                    path.line_to(q(9.0, 15.0));
                    path.close();
                    path.move_to(q(9.0, 2.0));
                    path.line_to(q(9.0, 5.0));
                    path.move_to(q(9.0, 19.0));
                    path.line_to(q(9.0, 22.0));
                    path.move_to(q(2.0, 9.0));
                    path.line_to(q(5.0, 9.0));
                    path.move_to(q(19.0, 9.0));
                    path.line_to(q(22.0, 9.0));
                    path.move_to(q(15.0, 2.0));
                    path.line_to(q(15.0, 5.0));
                    path.move_to(q(15.0, 19.0));
                    path.line_to(q(15.0, 22.0));
                    path.move_to(q(2.0, 15.0));
                    path.line_to(q(5.0, 15.0));
                    path.move_to(q(19.0, 15.0));
                    path.line_to(q(22.0, 15.0));
                }
                Icon::CloudOff => {
                    path.move_to(q(7.0, 19.0));
                    path.arc_to(arc(5.0), px(0.), false, true, q(7.0, 9.0));
                    path.arc_to(arc(6.0), px(0.), false, true, q(18.5, 9.5));
                    path.arc_to(arc(4.75), px(0.), false, true, q(18.0, 19.0));
                    path.close();
                    path.move_to(q(3.0, 3.0));
                    path.line_to(q(21.0, 21.0));
                }
                Icon::Globe => {
                    path.move_to(q(22.0, 12.0));
                    path.arc_to(arc(10.0), px(0.), true, true, q(2.0, 12.0));
                    path.arc_to(arc(10.0), px(0.), true, true, q(22.0, 12.0));
                    path.move_to(q(2.0, 12.0));
                    path.line_to(q(22.0, 12.0));
                    path.move_to(q(12.0, 2.0));
                    path.arc_to(
                        point(arc(4.5).x, arc(10.0).y),
                        px(0.),
                        false,
                        true,
                        q(12.0, 22.0),
                    );
                    path.arc_to(
                        point(arc(4.5).x, arc(10.0).y),
                        px(0.),
                        false,
                        true,
                        q(12.0, 2.0),
                    );
                }
                Icon::Download => {
                    path.move_to(q(21.0, 15.0));
                    path.line_to(q(21.0, 21.0));
                    path.line_to(q(3.0, 21.0));
                    path.line_to(q(3.0, 15.0));
                    path.move_to(q(12.0, 3.0));
                    path.line_to(q(12.0, 15.0));
                    path.move_to(q(7.0, 10.0));
                    path.line_to(q(12.0, 15.0));
                    path.line_to(q(17.0, 10.0));
                }
                Icon::Languages => {
                    path.move_to(q(5.0, 8.0));
                    path.line_to(q(11.0, 14.0));
                    path.move_to(q(4.0, 14.0));
                    path.line_to(q(10.0, 8.0));
                    path.line_to(q(12.0, 5.0));
                    path.move_to(q(2.0, 5.0));
                    path.line_to(q(14.0, 5.0));
                    path.move_to(q(7.0, 2.0));
                    path.line_to(q(8.0, 2.0));
                    path.move_to(q(12.0, 22.0));
                    path.line_to(q(17.0, 12.0));
                    path.line_to(q(22.0, 22.0));
                    path.move_to(q(14.0, 18.0));
                    path.line_to(q(20.0, 18.0));
                }
                Icon::EarOff => {
                    path.move_to(q(6.0, 8.5));
                    path.arc_to(arc(6.25), px(0.), false, true, q(18.5, 8.5));
                    path.line_to(q(15.0, 14.0));
                    path.line_to(q(13.0, 18.0));
                    path.arc_to(arc(3.5), px(0.), false, true, q(6.5, 18.0));
                    path.move_to(q(2.0, 2.0));
                    path.line_to(q(22.0, 22.0));
                }
                Icon::Pointer => {
                    path.move_to(q(4.0, 4.0));
                    path.line_to(q(11.0, 20.5));
                    path.line_to(q(13.0, 13.0));
                    path.line_to(q(20.5, 11.0));
                    path.close();
                }
                Icon::ChevronRight => {
                    path.move_to(q(9.0, 18.0));
                    path.line_to(q(15.0, 12.0));
                    path.line_to(q(9.0, 6.0));
                }
                Icon::Microphone => {
                    path.move_to(p(6., 4.5));
                    path.arc_to(radii(2.), px(0.), false, true, p(10., 4.5));
                    path.line_to(p(10., 8.));
                    path.arc_to(radii(2.), px(0.), false, true, p(6., 8.));
                    path.close();
                    path.move_to(p(3.5, 7.5));
                    path.arc_to(radii(4.5), px(0.), false, false, p(12.5, 7.5));
                    path.move_to(p(8., 12.));
                    path.line_to(p(8., 14.5));
                    path.move_to(p(5.5, 14.5));
                    path.line_to(p(10.5, 14.5));
                }
                Icon::Hand => {
                    path.move_to(p(5., 8.));
                    path.line_to(p(5., 3.5));
                    path.move_to(p(8., 7.));
                    path.line_to(p(8., 2.5));
                    path.move_to(p(11., 8.));
                    path.line_to(p(11., 4.));
                    path.move_to(p(5., 10.));
                    path.arc_to(radii(3.), px(0.), false, false, p(11., 10.));
                    path.line_to(p(11., 8.));
                    path.move_to(p(5., 10.));
                    path.line_to(p(5., 8.));
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(color));
            }
        },
    )
    .size(px(dimension))
    .flex_none()
}

struct Hint(String, crate::presentation::ShellPalette);

impl gpui::Render for Hint {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        gpui::div()
            .px_2()
            .py_1()
            .rounded(px(6.))
            .bg(rgb(self.1.sheet))
            .text_color(rgb(self.1.ink))
            .text_size(px(12.))
            .border_1()
            .border_color(rgb(self.1.subtle))
            .shadow(crate::gpui_host::shell::lifted(self.1))
            .child(self.0.clone())
    }
}

pub(crate) fn hint(
    label: &str,
    palette: crate::presentation::ShellPalette,
) -> impl Fn(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView + use<> {
    let label = label.to_owned();
    move |_, cx| cx.new(|_| Hint(label.clone(), palette)).into()
}

#[cfg(test)]
mod tests {
    use super::Icon;

    #[test]
    fn ops_nav_and_scenery_icons_are_distinct_variants() {
        let icons = [
            Icon::Folder,
            Icon::People,
            Icon::Bot,
            Icon::Terminal,
            Icon::PieChart,
            Icon::Chart,
            Icon::Grid,
            Icon::Activity,
        ];
        for (i, left) in icons.iter().enumerate() {
            for right in &icons[i + 1..] {
                assert_ne!(left, right);
            }
        }
    }
}
