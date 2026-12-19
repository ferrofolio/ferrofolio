//! A single-series line chart with a time range picker and a hover
//! crosshair, for the detail pages.

use chrono::{Months, NaiveDate};
use leptos::prelude::*;

use crate::format::amount;
use rust_decimal::Decimal;
use rust_decimal::prelude::{FromPrimitive, ToPrimitive};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Range {
    Month,
    HalfYear,
    Year,
    Max,
}

impl Range {
    const ALL: [Range; 4] = [Range::Month, Range::HalfYear, Range::Year, Range::Max];

    fn label(self) -> &'static str {
        match self {
            Range::Month => "1M",
            Range::HalfYear => "6M",
            Range::Year => "1J",
            Range::Max => "Max",
        }
    }

    fn start(self, last: NaiveDate) -> Option<NaiveDate> {
        let months = match self {
            Range::Month => 1,
            Range::HalfYear => 6,
            Range::Year => 12,
            Range::Max => return None,
        };
        last.checked_sub_months(Months::new(months))
    }
}

/// Day, value and the value it is measured against (e.g. the purchase
/// cost): above it the line is green, below it red.
pub type Point = (NaiveDate, Decimal, Decimal);

/// The points of `points` inside `range`, counted back from the last one.
pub fn in_range(points: &[Point], range: Range) -> Vec<Point> {
    let Some(last) = points.last().map(|p| p.0) else {
        return Vec::new();
    };
    let start = range.start(last);
    points
        .iter()
        .filter(|(d, _, _)| start.is_none_or(|s| *d >= s))
        .copied()
        .collect()
}

#[component]
pub fn RangePicker(range: RwSignal<Range>) -> impl IntoView {
    view! {
        <div class="bg-muted text-muted-foreground inline-flex w-fit items-center rounded-lg p-[3px]" role="group" aria-label="Zeitraum">
            {Range::ALL.into_iter().map(|r| {
                let active = move || range.get() == r;
                view! {
                    <button
                        type="button"
                        aria-pressed=move || active().to_string()
                        class=move || format!(
                            "inline-flex h-7 items-center rounded-md px-2.5 text-xs font-medium {}",
                            if active() { "bg-background text-foreground shadow-sm dark:bg-input/30" } else { "hover:text-foreground" },
                        )
                        on:click=move |_| range.set(r)
                    >
                        {r.label()}
                    </button>
                }
            }).collect_view()}
        </div>
    }
}

const W: f64 = 800.0;
const H: f64 = 220.0;
const GAIN: &str = "oklch(0.596 0.145 163.225)";
const LOSS: &str = "oklch(0.577 0.245 27.325)";

/// Consecutive stretches of the line on one side of the baseline, split
/// where the line crosses it: (gain?, points).
fn runs(xy: &[(f64, f64)], diffs: &[f64]) -> Vec<(bool, Vec<(f64, f64)>)> {
    let mut out: Vec<(bool, Vec<(f64, f64)>)> = Vec::new();
    for (i, (p, d)) in xy.iter().zip(diffs).enumerate() {
        let gain = *d >= 0.0;
        match out.last_mut() {
            Some((g, run)) if *g == gain => run.push(*p),
            Some((_, run)) => {
                // Where the difference reaches zero between i-1 and i.
                let (prev, dp) = (xy[i - 1], diffs[i - 1]);
                let t = if dp == *d { 0.0 } else { dp / (dp - d) };
                let cross = (prev.0 + t * (p.0 - prev.0), prev.1 + t * (p.1 - prev.1));
                run.push(cross);
                out.push((gain, vec![cross, *p]));
            }
            None => out.push((gain, vec![*p])),
        }
    }
    out
}

fn line_path(pts: &[(f64, f64)]) -> String {
    pts.iter()
        .enumerate()
        .map(|(i, (x, y))| format!("{}{x:.1},{y:.1}", if i == 0 { "M" } else { "L" }))
        .collect()
}

/// Line chart of `points` (oldest first). `unit` follows each value in the
/// tooltip, e.g. "€".
#[component]
pub fn LineChart(#[prop(into)] points: Signal<Vec<Point>>, #[prop(into)] unit: String) -> impl IntoView {
    let hover = RwSignal::new(None::<usize>);
    let geometry = Memo::new(move |_| {
        let pts = points.get();
        let values: Vec<f64> = pts.iter().map(|(_, v, _)| v.to_f64().unwrap_or(0.0)).collect();
        let diffs: Vec<f64> = pts
            .iter()
            .map(|(_, v, b)| (v - b).to_f64().unwrap_or(0.0))
            .collect();
        let (min, max) = values
            .iter()
            .fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
        let pad = ((max - min) * 0.08).max(max.abs() * 0.005).max(0.01);
        let (lo, hi) = (min - pad, max + pad);
        let n = values.len();
        let xy: Vec<(f64, f64)> = values
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let x = if n > 1 {
                    i as f64 / (n - 1) as f64 * W
                } else {
                    W / 2.0
                };
                let y = H - (v - lo) / (hi - lo) * H;
                (x, y)
            })
            .collect();
        let runs = runs(&xy, &diffs);
        (xy, min, max, runs)
    });
    let segments = move || {
        geometry.with(|(_, _, _, runs)| {
            runs.iter()
                .map(|(gain, pts)| {
                    let line = line_path(pts);
                    let area = match (pts.first(), pts.last()) {
                        (Some(a), Some(b)) => format!("{line} L{:.1},{H} L{:.1},{H} Z", b.0, a.0),
                        _ => String::new(),
                    };
                    let (color, fill) = if *gain { (GAIN, "url(#ff-gain)") } else { (LOSS, "url(#ff-loss)") };
                    view! {
                        <path d=area fill=fill />
                        <path d=line fill="none" stroke=color stroke-width="2" stroke-linejoin="round" stroke-linecap="round" vector-effect="non-scaling-stroke" />
                    }
                })
                .collect_view()
        })
    };
    let on_move = move |ev: leptos::ev::PointerEvent| {
        use wasm_bindgen::JsCast;
        let Some(el) = ev
            .current_target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        else {
            return;
        };
        let rect = el.get_bounding_client_rect();
        let n = points.with_untracked(Vec::len);
        if n == 0 || rect.width() <= 0.0 {
            return;
        }
        let share = ((f64::from(ev.client_x()) - rect.left()) / rect.width()).clamp(0.0, 1.0);
        hover.set(Some((share * (n - 1) as f64).round() as usize));
    };
    let unit = StoredValue::new(unit);
    let fmt = move |v: Decimal| format!("{} {}", amount(v), unit.get_value());
    let fmt2 = fmt;
    let tooltip = move || {
        let i = hover.get()?;
        let (d, v, base) = points.with(|p| p.get(i).copied())?;
        let gain = (!base.is_zero()).then(|| {
            let g = v - base;
            let (sign, class) = if g.is_sign_negative() && !g.is_zero() {
                ("", "text-red-600 dark:text-red-400")
            } else {
                ("+", "text-emerald-600 dark:text-emerald-400")
            };
            view! { <div class=format!("tabular-nums {class}")>{format!("{sign}{}", fmt(g))}</div> }
        });
        let (x, y) = geometry.with(|(xy, _, _, _)| xy.get(i).copied())?;
        let left = x / W * 100.0;
        Some(view! {
            <div class="pointer-events-none absolute inset-y-0 w-px bg-foreground/30" style=format!("left: {left:.2}%")></div>
            <div
                class="bg-foreground pointer-events-none absolute size-2.5 -translate-x-1/2 -translate-y-1/2 rounded-full ring-2 ring-background"
                style=format!("left: {left:.2}%; top: {:.2}%", y / H * 100.0)
            ></div>
            <div
                class="bg-popover text-popover-foreground pointer-events-none absolute top-0 z-10 rounded-md border px-2 py-1 text-xs whitespace-nowrap shadow-md"
                style=format!("left: {left:.2}%; transform: translateX({}%)", if left > 70.0 { -105 } else { 5 })
            >
                <div class="text-muted-foreground">{d.format("%d.%m.%Y").to_string()}</div>
                <div class="font-medium tabular-nums">{fmt(v)}</div>
                {gain}
            </div>
        })
    };
    let empty = move || points.with(|p| p.len() < 2);
    let first_last = move || {
        points.with(|p| match (p.first(), p.last()) {
            (Some(a), Some(b)) => (
                a.0.format("%d.%m.%Y").to_string(),
                b.0.format("%d.%m.%Y").to_string(),
            ),
            _ => Default::default(),
        })
    };
    let extremes = move || {
        geometry.with(|(_, min, max, _)| {
            (
                fmt2(Decimal::from_f64(*max).unwrap_or_default()),
                fmt2(Decimal::from_f64(*min).unwrap_or_default()),
            )
        })
    };
    view! {
        <Show
            when=move || !empty()
            fallback=|| view! {
                <div class="text-muted-foreground flex h-40 items-center justify-center rounded-md border border-dashed text-sm">
                    "Noch zu wenig Daten für einen Verlauf."
                </div>
            }
        >
            <div class="grid gap-1">
                <div class="text-muted-foreground flex justify-end text-xs tabular-nums">{move || extremes().0}</div>
                <div
                    class="relative h-56 w-full touch-none select-none"
                    on:pointermove=on_move
                    on:pointerdown=on_move
                    on:pointerleave=move |_| hover.set(None)
                >
                    <svg viewBox=format!("0 0 {W} {H}") preserveAspectRatio="none" class="absolute inset-0 size-full overflow-visible" aria-hidden="true">
                        <defs>
                            <linearGradient id="ff-gain" x1="0" x2="0" y1="0" y2="1">
                                <stop offset="0%" stop-color=GAIN stop-opacity="0.2" />
                                <stop offset="100%" stop-color=GAIN stop-opacity="0" />
                            </linearGradient>
                            <linearGradient id="ff-loss" x1="0" x2="0" y1="0" y2="1">
                                <stop offset="0%" stop-color=LOSS stop-opacity="0.2" />
                                <stop offset="100%" stop-color=LOSS stop-opacity="0" />
                            </linearGradient>
                        </defs>
                        <line x1="0" x2=W y1=H y2=H stroke="var(--border)" stroke-width="1" vector-effect="non-scaling-stroke" />
                        {segments}
                    </svg>
                    {tooltip}
                </div>
                <div class="text-muted-foreground flex justify-between text-xs tabular-nums">
                    <span>{move || first_last().0}</span>
                    <span>{move || format!("Tief {}", extremes().1)}</span>
                    <span>{move || first_last().1}</span>
                </div>
            </div>
        </Show>
    }
}
