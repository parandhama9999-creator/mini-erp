//! Optional sample data, offered once during setup.

use serde_json::json;

use crate::{Db, Dec, Item, Party, PartyKind, Result};

impl Db {
    pub fn seed_demo(&mut self) -> Result<()> {
        if !self.list_items("")?.is_empty() {
            return Ok(());
        }
        let d = |s: &str| s.parse::<Dec>().expect("sample number");
        let mut party = |kind, code: &str, name: &str, state: &str| {
            self.save_party(&Party { kind, code: code.into(), name: name.into(), state_code: state.into(), credit_days: 30, ..Default::default() })
        };
        let sup = party(PartyKind::Supplier, "SUP001", "Sample Metals Pvt Ltd", "36")?;
        party(PartyKind::Customer, "CUS001", "Sample Aero Components", "29")?;
        party(PartyKind::Customer, "CUS002", "Sample Local Engineering", "36")?;

        let mut item = |code: &str, name: &str, uom: &str, cat: &str, hsn: &str, spec: &str, nums: [&str; 3], qc: bool, sup: Option<i64>| {
            self.save_item(&Item {
                code: code.into(), name: name.into(), uom: uom.into(), category: cat.into(), hsn: hsn.into(), spec: spec.into(), needs_qc: qc, supplier_id: sup,
                reorder_level: d(nums[0]), cost_price: d(nums[1]), sale_price: d(nums[2]), gst_rate: d("18"), ..Default::default()
            })
        };
        let rm = item("RM-AL2117", "Aluminium wire 2117-T4, 3.2 mm", "KG", "Raw material", "7605", "", ["50", "420", "0"], false, Some(sup))?;
        let ti = item("RM-TI64", "Titanium wire Ti-6Al-4V, 4.8 mm", "KG", "Raw material", "8108", "", ["10", "6500", "0"], true, Some(sup))?;
        let riv = item("FG-RIV-0408", "Solid rivet, 1/8 x 1/2 in", "NOS", "Finished", "7616", "Sample drawing R-0408", ["5000", "1.2", "2.5"], false, None)?;
        let slv = item("FG-SLV-0610", "Blind rivet sleeve 6-10", "NOS", "Finished", "7616", "Sample drawing S-0610", ["2000", "3.1", "6"], false, None)?;
        let pin = item("FG-PIN-0306", "Shear pin, 3/16 x 3/8 in", "NOS", "Finished", "8108", "Sample drawing P-0306", ["500", "24", "55"], true, None)?;
        self.save_bom_line(riv, rm, d("0.0006"))?;
        self.save_bom_line(slv, rm, d("0.0015"))?;
        self.save_bom_line(pin, ti, d("0.002"))?;

        for (code, name, rate) in [("HDR", "Cold heading", "900"), ("GRD", "Centreless grinding", "700"), ("HT", "Heat treatment", "1200")] {
            self.save_register("work_centers", 0, json!({ "code": code, "name": name, "hour_rate": rate, "hours_per_day": "8" }).as_object().expect("object"))?;
        }
        let centres = self.options("work_centers")?;
        for (i, (code, op, setup, run)) in [("HDR", "Head", "45", "0.02"), ("HT", "Heat treat", "30", "0.05"), ("GRD", "Grind shank", "20", "0.06")].iter().enumerate() {
            let wc = centres.iter().find(|c| c["label"].as_str().is_some_and(|l| l.starts_with(code))).and_then(|c| c["id"].as_i64()).unwrap_or(0);
            self.save_routing_line(0, pin, (i as i64 + 1) * 10, op, wc, d(setup), d(run))?;
        }
        self.save_plan_line(0, ti, "Wire diameter (mm)", "4.80", Some(d("4.77")), Some(d("4.83")), "Micrometer")?;
        self.save_plan_line(0, ti, "Mill certificate", "Received and matches heat", None, None, "Document check")?;
        self.save_plan_line(0, pin, "Shank diameter (mm)", "4.76", Some(d("4.74")), Some(d("4.76")), "Micrometer")?;
        self.save_plan_line(0, pin, "Shear strength (kN)", "", Some(d("11.7")), None, "Double shear test")?;
        self.save_plan_line(0, pin, "Visual", "No cracks or laps", None, None, "10x magnifier")?;
        Ok(())
    }
}
