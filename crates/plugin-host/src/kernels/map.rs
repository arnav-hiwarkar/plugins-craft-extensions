use craft_plugin::{Map, Op, Pixel, Reg};

use super::{CLEAR, Image, pointwise};

#[derive(Clone, Copy)]
enum Val {
    Row,
    Src,
    Aux,
    Splat(Pixel),
}

#[derive(Clone, Copy)]
enum Arg<'a> {
    Row(&'a [Pixel]),
    Splat(Pixel),
}

impl Arg<'_> {
    fn at(&self, x: usize) -> Pixel {
        match self {
            Arg::Row(row) => row.get(x).copied().unwrap_or(CLEAR),
            Arg::Splat(p) => *p,
        }
    }
}

#[derive(Default)]
pub(crate) struct Regs {
    rows: Vec<Vec<Pixel>>,
    vals: Vec<Val>,
}

fn each(f: impl Fn(usize) -> f32) -> Pixel {
    [f(0), f(1), f(2), f(3)]
}

fn lanes(f: impl Fn(f32) -> f32) -> impl Fn(Pixel) -> Pixel {
    move |p| each(|c| f(p[c]))
}

fn lanes2(f: impl Fn(f32, f32) -> f32) -> impl Fn(Pixel, Pixel) -> Pixel {
    move |a, b| each(|c| f(a[c], b[c]))
}

fn apply1(a: Arg, out: &mut [Pixel], f: impl Fn(Pixel) -> Pixel) -> Val {
    match a {
        Arg::Splat(p) => Val::Splat(f(p)),
        Arg::Row(row) => {
            out.iter_mut().zip(row).for_each(|(o, p)| *o = f(*p));
            Val::Row
        }
    }
}

fn apply2(a: Arg, b: Arg, out: &mut [Pixel], f: impl Fn(Pixel, Pixel) -> Pixel) -> Val {
    match (a, b) {
        (Arg::Splat(a), Arg::Splat(b)) => return Val::Splat(f(a, b)),
        (Arg::Row(a), Arg::Row(b)) => out.iter_mut().zip(a.iter().zip(b)).for_each(|(o, (a, b))| *o = f(*a, *b)),
        (Arg::Row(a), Arg::Splat(b)) => out.iter_mut().zip(a).for_each(|(o, a)| *o = f(*a, b)),
        (Arg::Splat(a), Arg::Row(b)) => out.iter_mut().zip(b).for_each(|(o, b)| *o = f(a, *b)),
    }
    Val::Row
}

fn apply3(a: Arg, b: Arg, c: Arg, out: &mut [Pixel], f: impl Fn(Pixel, Pixel, Pixel) -> Pixel) -> Val {
    match (a, b, c) {
        (Arg::Splat(a), Arg::Splat(b), Arg::Splat(c)) => return Val::Splat(f(a, b, c)),
        (Arg::Row(a), Arg::Splat(b), Arg::Splat(c)) => out.iter_mut().zip(a).for_each(|(o, a)| *o = f(*a, b, c)),
        _ => out.iter_mut().enumerate().for_each(|(x, o)| *o = f(a.at(x), b.at(x), c.at(x))),
    }
    Val::Row
}

fn scalar(v: f32) -> Pixel {
    [v; 4]
}

fn lut(table: &[Pixel], x: f32) -> Pixel {
    if table.len() < 2 {
        return CLEAR;
    }
    each(|c| pointwise::curve(table, c, x))
}

const SPAN: usize = 256;

fn part(row: &[Pixel], start: usize) -> &[Pixel] {
    row.get(start..(start + SPAN).min(row.len())).unwrap_or(&[])
}

pub(crate) fn row(map: &Map, src: &[Pixel], aux: &[Pixel], y: usize, whole: Option<Image>, regs: &mut Regs, out: &mut [Pixel]) {
    for (n, out) in out.chunks_mut(SPAN).enumerate() {
        let start = n * SPAN;
        span(map, part(src, start), part(aux, start), [start, y], whole, regs, out);
    }
}

fn span(map: &Map, src: &[Pixel], aux: &[Pixel], [left, y]: [usize; 2], whole: Option<Image>, regs: &mut Regs, out: &mut [Pixel]) {
    let Some(last) = map.code.len().checked_sub(1) else {
        out.fill(CLEAR);
        return;
    };
    let width = out.len();
    let Regs { rows, vals } = regs;
    rows.resize_with(last, Vec::new);
    vals.clear();
    for (k, op) in map.code.iter().enumerate() {
        let (done, rest) = rows.split_at_mut(k.min(last));
        let target: &mut [Pixel] = if k < last {
            let held = &mut rest[0];
            held.resize(width, CLEAR);
            held
        } else {
            &mut *out
        };
        let arg = |r: Reg| match vals.get(usize::from(r)) {
            Some(Val::Row) => Arg::Row(&done[usize::from(r)]),
            Some(Val::Src) => Arg::Row(src),
            Some(Val::Aux) => Arg::Row(aux),
            Some(Val::Splat(p)) => Arg::Splat(*p),
            None => Arg::Splat(CLEAR),
        };
        let val = match *op {
            Op::Src => Val::Src,
            Op::Aux => Val::Aux,
            Op::Const(i) => Val::Splat(map.consts.get(usize::from(i)).copied().unwrap_or(CLEAR)),
            Op::Pos => {
                let row_y = y as f32 + 0.5;
                target.iter_mut().enumerate().for_each(|(x, o)| *o = [(left + x) as f32 + 0.5, row_y, 0.0, 0.0]);
                Val::Row
            }
            Op::Add(a, b) => apply2(arg(a), arg(b), target, lanes2(|a, b| a + b)),
            Op::Sub(a, b) => apply2(arg(a), arg(b), target, lanes2(|a, b| a - b)),
            Op::Mul(a, b) => apply2(arg(a), arg(b), target, lanes2(|a, b| a * b)),
            Op::Div(a, b) => apply2(arg(a), arg(b), target, lanes2(|a, b| if b == 0.0 { 0.0 } else { a / b })),
            Op::Min(a, b) => apply2(arg(a), arg(b), target, lanes2(f32::min)),
            Op::Max(a, b) => apply2(arg(a), arg(b), target, lanes2(f32::max)),
            Op::Pow(a, b) => apply2(arg(a), arg(b), target, lanes2(|a, b| a.max(0.0).powf(b))),
            Op::Step(e, x) => apply2(arg(e), arg(x), target, lanes2(|e, x| if x >= e { 1.0 } else { 0.0 })),
            Op::Floor(a) => apply1(arg(a), target, lanes(f32::floor)),
            Op::Fract(a) => apply1(arg(a), target, lanes(|v| v - v.floor())),
            Op::Abs(a) => apply1(arg(a), target, lanes(f32::abs)),
            Op::Sqrt(a) => apply1(arg(a), target, lanes(|v| v.max(0.0).sqrt())),
            Op::Exp(a) => apply1(arg(a), target, lanes(f32::exp)),
            Op::Sin(a) => apply1(arg(a), target, lanes(f32::sin)),
            Op::Cos(a) => apply1(arg(a), target, lanes(f32::cos)),
            Op::Clamp(v, lo, hi) => apply3(arg(v), arg(lo), arg(hi), target, |v, lo, hi| each(|c| v[c].max(lo[c]).min(hi[c]))),
            Op::Mix(a, b, t) => apply3(arg(a), arg(b), arg(t), target, |a, b, t| each(|c| a[c] + (b[c] - a[c]) * t[c])),
            Op::Dot3(a, b) => apply2(arg(a), arg(b), target, |a, b| scalar(a[0] * b[0] + a[1] * b[1] + a[2] * b[2])),
            Op::Length2(a) => apply1(arg(a), target, |a| scalar((a[0] * a[0] + a[1] * a[1]).sqrt())),
            Op::Swizzle(a, picks) => {
                apply1(arg(a), target, |a| each(|c| a.get(usize::from(picks[c])).copied().unwrap_or(if picks[c] == 5 { 1.0 } else { 0.0 })))
            }
            Op::Merge(a, b, mask) => apply2(arg(a), arg(b), target, |a, b| each(|c| if mask >> c & 1 == 1 { b[c] } else { a[c] })),
            Op::Lut(a, t) => {
                let table = map.tables.get(usize::from(t)).map_or(&[][..], Vec::as_slice);
                apply1(arg(a), target, |a| lut(table, a[0]))
            }
            Op::Sample(r) => {
                let (offset, row_y) = (arg(r), y as f32 + 0.5);
                target.iter_mut().enumerate().for_each(|(x, o)| {
                    let d = offset.at(x);
                    let (sx, sy) = (((left + x) as f32 + 0.5 + d[0]).floor(), (row_y + d[1]).floor());
                    *o = match whole {
                        Some(image) if sx.is_finite() && sy.is_finite() => image.at(sx as isize, sy as isize),
                        _ => CLEAR,
                    };
                });
                Val::Row
            }
        };
        vals.push(val);
    }
    match vals.last() {
        Some(Val::Src) => out.iter_mut().zip(src).for_each(|(o, p)| *o = *p),
        Some(Val::Aux) => out.iter_mut().zip(aux).for_each(|(o, p)| *o = *p),
        Some(Val::Splat(p)) => out.fill(*p),
        Some(Val::Row) | None => {}
    }
}
