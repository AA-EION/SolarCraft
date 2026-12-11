// SPDX-License-Identifier: GPL-3.0-or-later
//! Independent hybrid ports exchanging energy through one monitored AC bus.
use super::{dc_for_ac, record_ac, BatteryBankFlow, Batt, Flows, TransferBudget,
    UnitInput, NORMAL, OUTAGE, SERVICES};
use crate::wiring::{Delivery, Link};
use solarcraft_model::{equipment::BatteryPort, plant::{BatteryModel, Coupling, EnergyUse, GridService,
    TimedBatteryOperation}, Project};
use std::collections::HashSet;

struct Bank<'a> {
    position: usize,
    unit: usize,
    port: &'a BatteryPort,
    state: Batt<'a>,
    meter: BatteryBankFlow,
}

struct PortHour<'a> {
    pv_dc: f64,
    charge: TransferBudget,
    discharge: TransferBudget,
    timed_charge: Option<&'a TimedBatteryOperation>,
    timed_discharge: Option<&'a TimedBatteryOperation>,
    dc_charge: f64,
    dc_discharge: f64,
    reverse: f64,
    grid_charge: f64,
    conversion_loss: f64,
}

struct Output {
    ac: f64,
    dc_used: f64,
    bus: f64,
    wire: f64,
    idle: f64,
}

impl PortHour<'_> {
    fn dc_input(&self) -> f64 { self.pv_dc - self.dc_charge + self.dc_discharge }

    fn output(&self, u: &UnitInput<'_>, ac: Delivery, k: usize) -> Output {
        let (ac_out, dc_used) = u.ac(self.dc_input(), k);
        let idle = if ac_out <= 0.0 && self.reverse == 0.0 {
            if self.pv_dc == 0.0 { u.spec.night_w } else { u.spec.standby_w.unwrap_or(u.spec.night_w) }
        } else { 0.0 };
        Output { ac: ac_out, dc_used, bus: ac.delivered(ac_out, u.spec.pac_max_w),
            wire: ac_out - ac.after_wire(ac_out, u.spec.pac_max_w), idle }
    }
}

pub(super) struct DcFleet<'a> {
    banks: Vec<Bank<'a>>,
    bound_units: HashSet<usize>,
}

#[derive(Default)]
pub(super) struct DcHour {
    pub balance: f64,
    pub ac: f64,
    pub pv_ac: f64,
    pub idle: f64,
    pub reverse: f64,
    pub clipped: f64,
    /// DC input below a unit's start threshold (part of `clipped`).
    pub threshold: f64,
    pub inverter_loss: f64,
    pub bus_loss: f64,
    pub cable_loss: f64,
    pub dc_charge: f64,
    pub ac_charge: f64,
    pub grid_charge: f64,
    pub discharge: f64,
    pub export: f64,
    pub conversion_loss: f64,
    pub self_discharge: f64,
}

impl<'a> Bank<'a> {
    fn hour(&self, pv_dc: f64, lh: u32, outage: bool) -> PortHour<'a> {
        let bt = &self.state;
        let (timed_charge, timed_discharge) = bt.timed(lh, outage);
        let mut charge = TransferBudget { terminal: self.port.p_charge_max_w, cells: bt.ch_limit() * bt.eta_cell };
        let mut discharge = TransferBudget { terminal: self.port.p_discharge_max_w, cells: (bt.dis_limit() / bt.eta_cell).min(bt.discharge_headroom()) };
        if let Some(t) = timed_charge {
            charge.terminal = charge.terminal.min(t.power_kw * 1000.0);
            charge.cells = charge.cells.min(((t.target_soc_pct / 100.0 - bt.soc()) * bt.e_cap).max(0.0));
        }
        if let Some(t) = timed_discharge {
            discharge.terminal = discharge.terminal.min(t.power_kw * 1000.0);
            discharge.cells = discharge.cells.min(((bt.soc() - t.target_soc_pct / 100.0) * bt.e_cap).max(0.0));
        }
        PortHour { pv_dc, charge, discharge, timed_charge, timed_discharge,
            dc_charge: 0.0, dc_discharge: 0.0, reverse: 0.0, grid_charge: 0.0, conversion_loss: 0.0 }
    }

    /// Port and cell efficiency of a charge (`charging`) or a discharge at a power; the cell share follows
    /// the battery's cell model (charge acceptance, Peukert, equivalent-circuit loss) when it has one.
    fn efficiency(&self, w: f64, charging: bool) -> f64 {
        let port_eta = if self.state.st.model == BatteryModel::Detailed { self.port.efficiency(w).max(0.5) }
            else { self.port.dc_dc_efficiency };
        port_eta * if charging { self.state.eta_ch(w) } else { self.state.eta_dis(w) }
    }

    fn charge_from_pv(&mut self, hour: &mut PortHour<'_>, available: f64) {
        let limit = available.min(hour.charge.terminal);
        let eta = self.efficiency(limit, true);
        if limit <= 0.0 || eta <= 0.0 { return; }
        let got = self.state.acc.charge((limit * eta).min(hour.charge.cells), &self.state.st.charge_priority);
        hour.dc_charge = got / eta;
        hour.charge.used(hour.dc_charge, got);
        hour.conversion_loss += hour.dc_charge - got;
    }

    fn reverse_charge(&mut self, hour: &mut PortHour<'_>, u: &UnitInput<'_>, available_pv: f64) {
        let bt = &mut self.state;
        let timed = hour.timed_charge.is_some();
        let reserve = bt.acc.cap[0];
        if !timed {
            if !bt.st.grid_charge_backup || hour.timed_discharge.is_some() { return; }
            if reserve > 0.0 && bt.acc.e[0] < 0.9 * reserve { bt.backup_recharging = true; }
            if !bt.backup_recharging { return; }
        }
        let limit = hour.charge.terminal.min(u.spec.pac_max_w);
        let eta = self.efficiency(limit, true) * u.spec.efficiency(limit);
        if limit <= 0.0 || eta <= 0.0 { return; }
        let bt = &mut self.state;
        let desired = (limit * eta).min(hour.charge.cells);
        let got = if timed {
            bt.acc.charge(desired, &bt.st.charge_priority)
        } else {
            bt.acc.charge_one(desired, EnergyUse::Backup)
        };
        if bt.acc.e[0] >= reserve * 0.999 { bt.backup_recharging = false; }
        hour.reverse = got / eta;
        hour.grid_charge = (hour.reverse - available_pv).max(0.0);
        hour.charge.used(hour.reverse, got);
        hour.conversion_loss += hour.reverse - got;
    }

    fn discharge(&mut self, hour: &mut PortHour<'_>, u: &UnitInput<'_>, ac: Delivery, k: usize,
        requested_bus: f64, accounts: &[EnergyUse],
    ) {
        if requested_bus <= 0.0 || hour.discharge.terminal <= 0.0 || hour.discharge.cells <= 0.0 { return; }
        let before = hour.output(u, ac, k);
        let rating = u.spec.pac_max_w;
        // Starting the inverter also removes its standby load from the common bus.
        let target = ac.upstream(before.bus + (requested_bus - before.idle).max(0.0), rating).min(rating);
        if target <= before.ac { return; }
        let dc_in = hour.dc_input();
        let target_dc = dc_for_ac(u.spec, target, u.v(k)).max(u.spec.start_power_w.unwrap_or(0.0));
        let limit = (target_dc - dc_in).clamp(0.0, hour.discharge.terminal);
        let eta = self.efficiency(limit, false);
        if limit <= 0.0 || eta <= 0.0 { return; }
        let cells = (limit / eta).min(hour.discharge.cells).min(self.state.acc.available(accounts));
        let (ac_out, dc_used) = u.ac(dc_in + cells * eta, k);
        let gain = ac.delivered(ac_out, rating) - before.bus + before.idle;
        // At the startup threshold a tiny discharge can create a larger AC step.
        if ac_out <= before.ac || gain > requested_bus + 1e-7 { return; }
        let out = (dc_used - dc_in).max(0.0).min(cells * eta);
        let drawn = self.state.acc.discharge(out / eta, accounts);
        let delivered = drawn * eta;
        hour.discharge.used(delivered, drawn);
        hour.dc_discharge += delivered;
        hour.conversion_loss += drawn - delivered;
    }
}

impl<'a> DcFleet<'a> {
    pub(super) fn new(p: &'a Project, units: &[UnitInput<'a>], hours: usize) -> Result<Option<Self>, String> {
        let bindings: Vec<_> = p.storage_banks().enumerate().filter_map(|(position, bank)| match &bank.coupling {
            Coupling::DcHybrid { unit_id } => Some((position, bank, unit_id)),
            _ => None,
        }).collect();
        if bindings.len() < 2 { return Ok(None); }
        let mut bound_units = HashSet::new();
        let mut banks = Vec::with_capacity(bindings.len());
        for (position, bank, id) in bindings {
            let unit = units.iter().position(|u| u.id == id).ok_or("hybrid inverter unit missing")?;
            if !bound_units.insert(unit) { return Err(format!("Hybrid inverter '{id}' already has a DC battery bank.")); }
            let port = units[unit].spec.battery_port.as_ref().ok_or("inverter has no battery port")?;
            let spec = p.library.battery(&bank.battery_id).ok_or("battery missing")?;
            banks.push(Bank { position, unit, port, state: Batt::new(bank, spec), meter: BatteryBankFlow::new(bank, hours) });
        }
        Ok(Some(Self { banks, bound_units }))
    }

    pub(super) fn binds(&self, unit: usize) -> bool { self.bound_units.contains(&unit) }
    /// Start every bank's thermal node at the first ambient temperature.
    pub(super) fn fx_init(&mut self, ambient_c: f64) {
        for bank in &mut self.banks { bank.state.fx_init(ambient_c); }
    }
    pub(super) fn states(&self) -> impl Iterator<Item = &Batt<'a>> { self.banks.iter().map(|bank| &bank.state) }
    pub(super) fn stored(&self) -> f64 { self.states().map(|state| state.acc.total()).sum() }
    pub(super) fn insert_meters(self, flows: &mut Vec<BatteryBankFlow>) {
        for bank in self.banks { flows.insert(bank.position, bank.meter); }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn step(
        &mut self, units: &[UnitInput<'_>], delivery: &[Delivery], links: &[Option<&Vec<Link>>], flows: &mut Flows,
        k: usize, lh: u32, net: f64, outage: bool, full_feed_in: bool, export_limit: Option<f64>,
        ambient_c: Option<f64>, step_h: f64,
    ) -> DcHour {
        let mut hours: Vec<_> = self.banks.iter().map(|bank| bank.hour(units[bank.unit].dc_w[k].max(0.0), lh, outage)).collect();
        let mut result = DcHour { balance: net, ..Default::default() };
        let exchange = |before: Output, after: Output| (after.bus - before.bus) + before.idle - after.idle;
        for (bank, hour) in self.banks.iter().zip(&hours) {
            let out = hour.output(&units[bank.unit], delivery[bank.unit], k);
            result.balance += out.bus - out.idle;
        }
        for (bank, hour) in self.banks.iter_mut().zip(&mut hours) {
            if result.balance < -1e-9 || hour.timed_discharge.is_some() { continue; }
            let u = &units[bank.unit];
            let ac = delivery[bank.unit];
            let before = hour.output(u, ac, k);
            let idle = u.spec.standby_w.unwrap_or(u.spec.night_w);
            let available_bus = if before.ac > 0.0 { (result.balance - idle).max(0.0) } else { result.balance };
            let upstream = ac.upstream((before.bus - available_bus).max(0.0), u.spec.pac_max_w);
            let dc_target = if upstream > 0.0 {
                dc_for_ac(u.spec, upstream, u.v(k)).max(u.spec.start_power_w.unwrap_or(0.0))
            } else { 0.0 };
            bank.charge_from_pv(hour, (hour.pv_dc - dc_target).max(0.0));
            result.balance += exchange(before, hour.output(u, ac, k));
            result.dc_charge += hour.dc_charge;
        }
        if result.dc_charge <= 1e-9 {
            for (bank, hour) in self.banks.iter_mut().zip(&mut hours) {
                let u = &units[bank.unit];
                let ac = delivery[bank.unit];
                let before = hour.output(u, ac, k);
                let ordinary = hour.timed_charge.is_none() && hour.timed_discharge.is_none();
                if ordinary && (!full_feed_in || outage) {
                    bank.discharge(hour, u, ac, k, (-result.balance).max(0.0), if outage { &OUTAGE } else { &NORMAL });
                }
                result.balance += exchange(before, hour.output(u, ac, k));
            }
            if !outage {
                for (bank, hour) in self.banks.iter_mut().zip(&mut hours) {
                    let headroom = export_limit.map_or(f64::INFINITY, |limit| (limit - result.balance).max(0.0));
                    let (request, accounts) = if hour.timed_discharge.is_some() {
                        (headroom, NORMAL.as_slice())
                    } else if hour.timed_charge.is_some() {
                        continue;
                    } else {
                        let request = match bank.state.st.grid_service {
                            GridService::PeakShaving { import_limit_kw } => (-result.balance - import_limit_kw * 1000.0).max(0.0),
                            GridService::ExportWindow { start_hour, end_hour, power_kw }
                                if super::battery_fleet::window(lh % 24, start_hour, end_hour) => headroom.min(power_kw * 1000.0),
                            _ => continue,
                        };
                        (request, SERVICES.as_slice())
                    };
                    let u = &units[bank.unit];
                    let ac = delivery[bank.unit];
                    let before = hour.output(u, ac, k);
                    let exported = result.balance.max(0.0);
                    bank.discharge(hour, u, ac, k, request, accounts);
                    result.balance += exchange(before, hour.output(u, ac, k));
                    result.export += result.balance.max(0.0) - exported;
                }
            }
        }
        if !outage && hours.iter().all(|hour| hour.dc_discharge <= 1e-9) {
            for (bank, hour) in self.banks.iter_mut().zip(&mut hours) {
                let u = &units[bank.unit];
                let ac = delivery[bank.unit];
                let before = hour.output(u, ac, k);
                if before.ac > 1e-9 { continue; }
                bank.reverse_charge(hour, u, (result.balance + before.idle).max(0.0));
                result.balance += exchange(before, hour.output(u, ac, k)) - hour.reverse;
            }
        }
        for (bank, hour) in self.banks.iter_mut().zip(hours) {
            let unit = &units[bank.unit];
            let out = hour.output(unit, delivery[bank.unit], k);
            result.ac += out.bus;
            result.idle += out.idle;
            result.clipped += (hour.dc_input() - out.dc_used).max(0.0);
            result.threshold += super::below_threshold(unit.spec, hour.dc_input());
            result.inverter_loss += out.dc_used - out.ac;
            result.bus_loss += out.ac - out.bus;
            result.cable_loss += out.wire;
            if out.dc_used > 0.0 {
                result.pv_ac += out.bus * ((hour.pv_dc - hour.dc_charge) / out.dc_used).clamp(0.0, 1.0);
            }
            if let Some(wires) = links[bank.unit] { record_ac(flows, wires, out.wire); }
            result.reverse += hour.reverse;
            result.ac_charge += hour.reverse - hour.grid_charge;
            result.grid_charge += hour.grid_charge;
            result.discharge += hour.dc_discharge;
            result.conversion_loss += hour.conversion_loss;
            result.self_discharge += bank.state.finish_group_step(hour.dc_charge + hour.reverse, hour.dc_discharge,
                hour.conversion_loss, ambient_c, step_h);
            bank.meter.record_state(hour.dc_charge + hour.reverse, hour.grid_charge, hour.dc_discharge, &bank.state);
        }
        result
    }
}
