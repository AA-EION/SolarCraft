// SPDX-License-Identifier: GPL-3.0-or-later
import SwiftUI

struct MeteringTermsEdit {
    let saved: JSONDict
    var period: String
    var rollover: Bool
    var capKind: String
    var capValue: Double
    var minimumKind: String
    var minimumValue: Double

    init(_ saved: JSONDict = [:]) {
        self.saved = saved
        let cap = saved["credit_cap"] as? JSONDict ?? [:]
        let minimum = saved["minimum"] as? JSONDict ?? [:]
        period = str(saved, "period") == "annual" ? "annual" : "monthly"
        rollover = saved["rollover"] as? Bool ?? false
        capKind = cap["kind"] as? String ?? "none"
        capValue = num(cap, "kwh", num(cap, "percent"))
        minimumKind = minimum["kind"] as? String ?? "none"
        minimumValue = num(minimum, "amount", num(minimum, "kwh"))
    }

    func payload(changedPrice: Bool, required: Bool = false) -> JSONDict? {
        if !required && saved.isEmpty && period == "monthly" && !rollover && capKind == "none" && minimumKind == "none" { return nil }
        var terms = saved
        terms["period"] = period
        terms["rollover"] = rollover
        if changedPrice || terms["zone_rates"] == nil { terms["zone_rates"] = [JSONDict]() }
        switch capKind {
        case "bank_kwh": terms["credit_cap"] = ["kind": capKind, "kwh": capValue]
        case "production_percent": terms["credit_cap"] = ["kind": capKind, "percent": capValue]
        default: terms.removeValue(forKey: "credit_cap")
        }
        switch minimumKind {
        case "annual_charge": terms["minimum"] = ["kind": minimumKind, "amount": minimumValue]
        case "monthly_kwh": terms["minimum"] = ["kind": minimumKind, "kwh": minimumValue]
        default: terms.removeValue(forKey: "minimum")
        }
        return terms
    }
}

struct MeteringTermsFields: View {
    @EnvironmentObject var m: AppModel
    @Binding var terms: MeteringTermsEdit

    var body: some View {
        Group {
            Picker(m.t("metering_period"), selection: $terms.period) {
                Text(m.t("metering_monthly")).tag("monthly")
                Text(m.t("metering_annual")).tag("annual")
            }
            Toggle(m.t("metering_rollover"), isOn: $terms.rollover)
            Picker(m.t("metering_cap"), selection: $terms.capKind) {
                Text(m.t("gs_none")).tag("none")
                Text(m.t("metering_cap_kwh")).tag("bank_kwh")
                Text(m.t("metering_cap_pv_pct")).tag("production_percent")
            }
            if terms.capKind != "none" { NumField(label: m.t("metering_value"), value: $terms.capValue) }
            Picker(m.t("metering_minimum"), selection: $terms.minimumKind) {
                Text(m.t("gs_none")).tag("none")
                Text(m.t("metering_annual_charge")).tag("annual_charge")
                Text(m.t("metering_monthly_kwh")).tag("monthly_kwh")
            }
            if terms.minimumKind != "none" { NumField(label: m.t("metering_value"), value: $terms.minimumValue) }
        }
    }
}
