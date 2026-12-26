//! Numbers from several runs, and the tables made of them.

use serde_json::{Value, json};

/// The value `q` (0 to 1) of the way through, in order.
pub fn quantile(v: &[f64], q: f64) -> f64 {
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    match v.len() {
        0 => f64::NAN,
        n => v[((n - 1) as f64 * q).round() as usize],
    }
}

/// One line of the table: what was measured, in each run.
pub struct Row {
    pub group: &'static str,
    pub name: String,
    pub unit: &'static str,
    pub runs: Vec<f64>,
}

#[derive(Default)]
pub struct Table {
    pub rows: Vec<Row>,
}

impl Table {
    /// Another run's value for a line.
    pub fn add(&mut self, group: &'static str, name: &str, unit: &'static str, v: f64) {
        match self
            .rows
            .iter_mut()
            .find(|r| r.group == group && r.name == name)
        {
            Some(r) => r.runs.push(v),
            None => self.rows.push(Row {
                group,
                name: name.into(),
                unit,
                runs: vec![v],
            }),
        }
    }

    /// The lines for frames recorded by the app.
    pub fn frames(&mut self, group: &'static str, v: &Value) {
        let list = |k: &str| -> Vec<f64> {
            let a = v[k].as_array().into_iter().flatten();
            a.filter_map(Value::as_f64).collect()
        };
        let (draw, present, gap) = (list("draw"), list("present"), list("gap"));
        let secs = v["seconds"].as_f64().unwrap_or(1.);
        self.add(group, "frames a second", "/s", draw.len() as f64 / secs);
        if draw.is_empty() {
            return;
        }
        self.add(group, "drawing a frame, median", "ms", quantile(&draw, 0.5));
        self.add(group, "drawing a frame, 99 %", "ms", quantile(&draw, 0.99));
        self.add(group, "drawing a frame, worst", "ms", quantile(&draw, 1.));
        let all: Vec<f64> = draw.iter().zip(&present).map(|(a, b)| a + b).collect();
        self.add(
            group,
            "with handing it to the GPU, 99 %",
            "ms",
            quantile(&all, 0.99),
        );
        self.add(
            group,
            "between two frames, 99 %",
            "ms",
            quantile(&gap, 0.99),
        );
        let busy = draw.iter().sum::<f64>() / (secs * 1000.) * 100.;
        self.add(group, "drawing, share of the window's thread", "%", busy);
    }

    pub fn markdown(&self) -> String {
        let mut out = String::new();
        let mut group = "";
        for r in &self.rows {
            if r.group != group {
                group = r.group;
                out += &format!(
                    "\n### {group}\n\n| | Median | Lowest to highest | Runs |\n|---|---:|---:|---:|\n"
                );
            }
            let q = |q| quantile(&r.runs, q);
            out += &format!(
                "| {} | {} {} | {} to {} | {} |\n",
                r.name,
                short(q(0.5)),
                r.unit,
                short(q(0.)),
                short(q(1.)),
                r.runs.len()
            );
        }
        out
    }

    pub fn json(&self) -> Value {
        self.rows
            .iter()
            .map(|r| json!({"group": r.group, "name": r.name, "unit": r.unit, "runs": r.runs}))
            .collect()
    }
}

fn short(v: f64) -> String {
    match v.abs() {
        a if a >= 100. => format!("{v:.0}"),
        a if a >= 10. => format!("{v:.1}"),
        _ => format!("{v:.2}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantiles_are_values_that_were_measured() {
        let v = [5., 1., 3., 2., 4.];
        assert_eq!(
            [0., 0.5, 0.99, 1.].map(|q| quantile(&v, q)),
            [1., 3., 5., 5.]
        );
        assert!(quantile(&[], 0.5).is_nan());
    }

    #[test]
    fn runs_gather_in_one_line() {
        let mut t = Table::default();
        t.add("Start", "warm", "ms", 200.);
        t.add("Start", "warm", "ms", 100.);
        t.add("Start", "warm", "ms", 150.);
        let m = t.markdown();
        assert!(m.contains("| warm | 150 ms | 100 to 200 | 3 |"), "{m}");
    }
}
