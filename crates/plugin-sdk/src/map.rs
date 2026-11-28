use std::cell::RefCell;
use std::ops::{Add, Div, Mul, Sub};

use serde::{Deserialize, Serialize};

use crate::kernels::MAX_CURVE_POINTS;
use crate::wire::Pixel;

pub const MAX_MAP_OPS: usize = 256;
pub const MAX_MAP_TABLES: usize = 8;

/// The index of an earlier op in [`Map::code`]; register `k` holds the result of `code[k]`.
pub type Reg = u16;

/// One step of a [`Map`]. Every value is a vec4 of `f32`, and each op works lane by lane unless it says otherwise.
///
/// - Register `k` is the result of `code[k]`; an op reads only registers below its own index, and the map's
///   result is the last register.
/// - `Src` is the source pixel and `Aux` the aux pixel.
/// - `Pos` is `[x + 0.5, y + 0.5, 0, 0]`, in pixels of the image the pass writes.
/// - `Const(i)` is `consts[i]`.
/// - `Div` gives 0 where the divisor is 0. `Sqrt` and `Pow` clamp their base to at least 0.
/// - `Step(e, x)` is 1 where `x >= e`, otherwise 0. `Fract(x)` is `x - floor(x)`.
/// - `Clamp(x, lo, hi)` is `min(max(x, lo), hi)`. `Mix(a, b, t)` is `a + (b - a) * t`.
/// - `Dot3` (of `.xyz`) and `Length2` (of `.xy`) put their scalar in all four lanes.
/// - `Swizzle(r, lanes)`: lane codes 0-3 pick that lane of `r`, 4 gives 0.0 and 5 gives 1.0.
/// - `Merge(a, b, mask)` takes lane i from `b` where bit i of `mask` is set, otherwise from `a`.
/// - `Lut(r, t)` samples table `t` at lane 0 of `r`, clamped to [0, 1], interpolating linearly between entries.
/// - `Sample(r)` reads the source pixel whose square holds `Pos + r.xy`, and transparent outside the image.
///   A map with `Sample` is not pointwise, so it is not fused with the passes around it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Src,
    Aux,
    Pos,
    Const(u16),
    Add(Reg, Reg),
    Sub(Reg, Reg),
    Mul(Reg, Reg),
    Div(Reg, Reg),
    Min(Reg, Reg),
    Max(Reg, Reg),
    Pow(Reg, Reg),
    Step(Reg, Reg),
    Floor(Reg),
    Fract(Reg),
    Abs(Reg),
    Sqrt(Reg),
    Exp(Reg),
    Sin(Reg),
    Cos(Reg),
    Clamp(Reg, Reg, Reg),
    Mix(Reg, Reg, Reg),
    Dot3(Reg, Reg),
    Length2(Reg),
    Swizzle(Reg, [u8; 4]),
    Merge(Reg, Reg, u8),
    Lut(Reg, u16),
    Sample(Reg),
}

/// Arithmetic on each pixel and its position, run by the host on the CPU and the GPU. Build one with
/// [`Map::build`] and run it with [`crate::PlanPass::map`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Map {
    pub code: Vec<Op>,
    #[serde(default)]
    pub consts: Vec<Pixel>,
    #[serde(default)]
    pub tables: Vec<Vec<Pixel>>,
}

impl Op {
    fn regs(&self) -> Vec<Reg> {
        match *self {
            Op::Src | Op::Aux | Op::Pos | Op::Const(_) => Vec::new(),
            Op::Floor(a)
            | Op::Fract(a)
            | Op::Abs(a)
            | Op::Sqrt(a)
            | Op::Exp(a)
            | Op::Sin(a)
            | Op::Cos(a)
            | Op::Length2(a)
            | Op::Swizzle(a, _)
            | Op::Lut(a, _)
            | Op::Sample(a) => vec![a],
            Op::Add(a, b)
            | Op::Sub(a, b)
            | Op::Mul(a, b)
            | Op::Div(a, b)
            | Op::Min(a, b)
            | Op::Max(a, b)
            | Op::Pow(a, b)
            | Op::Step(a, b)
            | Op::Dot3(a, b)
            | Op::Merge(a, b, _) => vec![a, b],
            Op::Clamp(a, b, c) | Op::Mix(a, b, c) => vec![a, b, c],
        }
    }
}

impl Map {
    /// Builds a map from the value `f` returns.
    ///
    /// ```
    /// use craft_plugin::Map;
    /// let levels = 4.0;
    /// let posterize = Map::build(|m| {
    ///     let p = m.src();
    ///     ((p * levels + 0.5).floor() / levels).rgb_with_alpha_of(p)
    /// });
    /// assert!(posterize.pointwise());
    /// ```
    pub fn build(f: impl for<'a> FnOnce(&'a MapBuilder) -> V<'a>) -> Map {
        let builder = MapBuilder::default();
        let result = f(&builder).r;
        if usize::from(result) + 1 != builder.code.borrow().len() {
            builder.push(Op::Swizzle(result, [0, 1, 2, 3]));
        }
        Map { code: builder.code.into_inner(), consts: builder.consts.into_inner(), tables: builder.tables.into_inner() }
    }

    pub fn pointwise(&self) -> bool {
        !self.code.iter().any(|op| matches!(op, Op::Sample(_)))
    }

    pub fn reads_aux(&self) -> bool {
        self.code.contains(&Op::Aux)
    }

    pub(crate) fn check(&self, has_aux: bool) -> Result<(), String> {
        if !(1..=MAX_MAP_OPS).contains(&self.code.len()) {
            return Err(format!("`code` has {} ops; give 1 to {MAX_MAP_OPS}", self.code.len()));
        }
        if self.consts.len() > MAX_MAP_OPS {
            return Err(format!("`consts` has {} values; give at most {MAX_MAP_OPS}", self.consts.len()));
        }
        if self.consts.iter().flatten().any(|v| !v.is_finite()) {
            return Err("`consts` holds a value that is not a finite number".into());
        }
        if self.tables.len() > MAX_MAP_TABLES {
            return Err(format!("`tables` has {} tables; give at most {MAX_MAP_TABLES}", self.tables.len()));
        }
        if let Some((t, table)) = self.tables.iter().enumerate().find(|(_, table)| !(2..=MAX_CURVE_POINTS).contains(&table.len())) {
            return Err(format!("table {t} has {} entries; each table needs 2 to {MAX_CURVE_POINTS}", table.len()));
        }
        if self.tables.iter().flatten().flatten().any(|v| !v.is_finite()) {
            return Err("`tables` holds a value that is not a finite number".into());
        }
        for (k, op) in self.code.iter().enumerate() {
            if let Some(r) = op.regs().into_iter().find(|r| usize::from(*r) >= k) {
                return Err(format!("op {k} ({op:?}) reads register {r}; an op reads only the registers before it"));
            }
            let refused = match *op {
                Op::Const(i) if usize::from(i) >= self.consts.len() => format!("there are {} consts", self.consts.len()),
                Op::Lut(_, t) if usize::from(t) >= self.tables.len() => format!("there are {} tables", self.tables.len()),
                Op::Swizzle(_, lanes) if lanes.iter().any(|lane| *lane > 5) => "lane codes are 0 to 5".to_string(),
                Op::Merge(_, _, mask) if mask > 0xF => "a mask has 4 bits".to_string(),
                Op::Aux if !has_aux => "the pass has no aux image; give it with `.aux(image)`".to_string(),
                _ => continue,
            };
            return Err(format!("op {k} ({op:?}) is refused: {refused}"));
        }
        Ok(())
    }
}

/// Records the ops of a [`Map`]; see [`Map::build`].
#[derive(Default)]
pub struct MapBuilder {
    code: RefCell<Vec<Op>>,
    consts: RefCell<Vec<Pixel>>,
    tables: RefCell<Vec<Vec<Pixel>>>,
}

/// A value in a [`Map`] being built. Arithmetic with another value or an `f32` records an op.
#[derive(Clone, Copy)]
pub struct V<'a> {
    b: &'a MapBuilder,
    r: Reg,
}

impl MapBuilder {
    fn push(&self, op: Op) -> V<'_> {
        let mut code = self.code.borrow_mut();
        code.push(op);
        V { b: self, r: (code.len() - 1) as Reg }
    }

    pub fn src(&self) -> V<'_> {
        self.push(Op::Src)
    }

    pub fn aux(&self) -> V<'_> {
        self.push(Op::Aux)
    }

    pub fn pos(&self) -> V<'_> {
        self.push(Op::Pos)
    }

    pub fn splat(&self, v: f32) -> V<'_> {
        self.vec4([v; 4])
    }

    pub fn vec4(&self, v: Pixel) -> V<'_> {
        let mut consts = self.consts.borrow_mut();
        consts.push(v);
        let at = (consts.len() - 1) as u16;
        drop(consts);
        self.push(Op::Const(at))
    }

    pub fn table(&self, entries: Vec<Pixel>) -> u16 {
        let mut tables = self.tables.borrow_mut();
        tables.push(entries);
        (tables.len() - 1) as u16
    }
}

impl<'a> V<'a> {
    fn op(self, op: Op) -> V<'a> {
        self.b.push(op)
    }

    pub fn floor(self) -> V<'a> {
        self.op(Op::Floor(self.r))
    }

    pub fn fract(self) -> V<'a> {
        self.op(Op::Fract(self.r))
    }

    pub fn abs(self) -> V<'a> {
        self.op(Op::Abs(self.r))
    }

    pub fn sqrt(self) -> V<'a> {
        self.op(Op::Sqrt(self.r))
    }

    pub fn exp(self) -> V<'a> {
        self.op(Op::Exp(self.r))
    }

    pub fn sin(self) -> V<'a> {
        self.op(Op::Sin(self.r))
    }

    pub fn cos(self) -> V<'a> {
        self.op(Op::Cos(self.r))
    }

    pub fn min(self, o: V<'a>) -> V<'a> {
        self.op(Op::Min(self.r, o.r))
    }

    pub fn max(self, o: V<'a>) -> V<'a> {
        self.op(Op::Max(self.r, o.r))
    }

    pub fn pow(self, o: V<'a>) -> V<'a> {
        self.op(Op::Pow(self.r, o.r))
    }

    /// 1 in each lane where `self` is at least `edge`, otherwise 0.
    pub fn step(self, edge: V<'a>) -> V<'a> {
        self.op(Op::Step(edge.r, self.r))
    }

    pub fn clamp(self, lo: f32, hi: f32) -> V<'a> {
        let (lo, hi) = (self.b.splat(lo), self.b.splat(hi));
        self.op(Op::Clamp(self.r, lo.r, hi.r))
    }

    pub fn mix(self, to: V<'a>, t: V<'a>) -> V<'a> {
        self.op(Op::Mix(self.r, to.r, t.r))
    }

    pub fn dot3(self, o: V<'a>) -> V<'a> {
        self.op(Op::Dot3(self.r, o.r))
    }

    pub fn length2(self) -> V<'a> {
        self.op(Op::Length2(self.r))
    }

    pub fn swizzle(self, lanes: [u8; 4]) -> V<'a> {
        self.op(Op::Swizzle(self.r, lanes))
    }

    pub fn merge(self, from: V<'a>, mask: u8) -> V<'a> {
        self.op(Op::Merge(self.r, from.r, mask))
    }

    pub fn rgb_with_alpha_of(self, a: V<'a>) -> V<'a> {
        self.merge(a, 0b1000)
    }

    pub fn splat_x(self) -> V<'a> {
        self.swizzle([0; 4])
    }

    pub fn lut(self, table: u16) -> V<'a> {
        self.op(Op::Lut(self.r, table))
    }

    pub fn sample(self) -> V<'a> {
        self.op(Op::Sample(self.r))
    }
}

macro_rules! arithmetic {
    ($($trait:ident $method:ident $op:ident),*) => {$(
        impl<'a> $trait for V<'a> {
            type Output = V<'a>;
            fn $method(self, o: V<'a>) -> V<'a> {
                self.op(Op::$op(self.r, o.r))
            }
        }
        impl<'a> $trait<f32> for V<'a> {
            type Output = V<'a>;
            fn $method(self, o: f32) -> V<'a> {
                let o = self.b.splat(o);
                self.op(Op::$op(self.r, o.r))
            }
        }
        impl<'a> $trait<V<'a>> for f32 {
            type Output = V<'a>;
            fn $method(self, o: V<'a>) -> V<'a> {
                let s = o.b.splat(self);
                o.op(Op::$op(s.r, o.r))
            }
        }
    )*};
}

arithmetic!(Add add Add, Sub sub Sub, Mul mul Mul, Div div Div);

#[cfg(test)]
mod tests {
    use super::{MAX_MAP_OPS, MAX_MAP_TABLES, Map, Op};
    use crate::HostKernel;

    const FRAME: [u32; 2] = [8, 4];

    #[test]
    fn map_validation_refuses_forward_refs_bad_consts_tables_and_aux() {
        let map = |code: Vec<Op>| Map { code, consts: vec![[0.5; 4]], tables: vec![vec![[0.0; 4], [1.0; 4]]] };
        let fine = map(vec![Op::Src, Op::Const(0), Op::Mul(0, 1), Op::Lut(2, 0), Op::Swizzle(3, [5, 4, 3, 0]), Op::Merge(4, 0, 0xF)]);
        let refused: Vec<(&str, Map, bool, &str)> = vec![
            ("empty", map(Vec::new()), false, "`code` has 0 ops"),
            ("too long", map(vec![Op::Src; MAX_MAP_OPS + 1]), false, "`code` has 257 ops"),
            ("reads itself", map(vec![Op::Src, Op::Add(0, 1)]), false, "reads register 1"),
            ("reads ahead", map(vec![Op::Src, Op::Clamp(0, 0, 2), Op::Pos]), false, "reads register 2"),
            ("missing const", map(vec![Op::Const(1)]), false, "there are 1 consts"),
            ("missing table", map(vec![Op::Src, Op::Lut(0, 1)]), false, "there are 1 tables"),
            ("bad lane", map(vec![Op::Src, Op::Swizzle(0, [0, 1, 2, 6])]), false, "lane codes are 0 to 5"),
            ("wide mask", map(vec![Op::Src, Op::Merge(0, 0, 0x10)]), false, "a mask has 4 bits"),
            ("aux without an aux image", map(vec![Op::Aux]), false, "the pass has no aux image"),
            ("short table", Map { tables: vec![vec![[0.0; 4]]], ..fine.clone() }, false, "table 0 has 1 entries"),
            ("many tables", Map { tables: vec![vec![[0.0; 4]; 2]; MAX_MAP_TABLES + 1], ..fine.clone() }, false, "`tables` has 9"),
            ("nan table", Map { tables: vec![vec![[0.0; 4], [f32::NAN; 4]]], ..fine.clone() }, false, "not a finite number"),
            ("infinite const", Map { consts: vec![[f32::INFINITY; 4]], ..fine.clone() }, false, "not a finite number"),
            ("many consts", Map { consts: vec![[0.0; 4]; MAX_MAP_OPS + 1], ..fine.clone() }, false, "`consts` has 257"),
        ];
        let check = |map: &Map, aux: bool| HostKernel::Map(map.clone()).check(FRAME, aux.then_some(FRAME), FRAME);
        assert_eq!(check(&fine, false), Ok(()));
        assert_eq!(check(&map(vec![Op::Aux]), true), Ok(()));
        for (case, map, aux, why) in refused {
            let error = check(&map, aux).expect_err(case);
            assert!(error.contains(why), "{case}: {error}");
        }
    }

    #[test]
    fn a_built_map_ends_on_the_value_it_returns_and_knows_when_it_samples() {
        let returned_early = Map::build(|m| {
            let p = m.src();
            let _unused = p * 2.0;
            p
        });
        assert_eq!(returned_early.code.last(), Some(&Op::Swizzle(0, [0, 1, 2, 3])));
        assert_eq!(HostKernel::Map(returned_early).check(FRAME, None, FRAME), Ok(()));
        let shifted = Map::build(|m| (m.vec4([1.0, 0.0, 0.0, 0.0])).sample());
        assert!(!shifted.pointwise() && !HostKernel::Map(shifted).pointwise());
        assert!(Map::build(|m| 1.0 - m.src()).pointwise());
    }
}
