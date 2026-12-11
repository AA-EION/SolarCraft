// SPDX-License-Identifier: GPL-3.0-or-later
import SwiftUI

/// Per-user options (PRJ-018): one document behind `ui_settings` / `set_ui_settings`, validated by the core.
struct OptionsSheet: View {
    @EnvironmentObject var m: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var language = "en"
    @State private var units = "metric"
    @State private var currency = ""
    @State private var template = ""
    @State private var autosave = 60
    @State private var diffuse = "weather"
    @State private var iam = "physical"
    @State private var cellTemperature = "faiman"
    @State private var folders = ""
    @State private var sharedPath = ""
    @State private var sharedWritable = false
    @State private var diagnostics = "errors"
    @State private var includeCustomer = false
    @State private var info: JSONDict = [:]
    @State private var templates: [String] = []

    private static let diffuseModels = ["weather", "erbs", "orgill_hollands", "reindl", "reindl_full", "boland", "brl", "disc", "dirint", "louche", "erbs_driesse"]
    private static let iamModels = ["physical", "ashrae", "martin_ruiz"]
    private static let cellModels = ["faiman", "noct", "pvsyst", "sandia"]

    var body: some View {
        Form {
            Picker(m.t("language"), selection: $language) {
                ForEach(dicts(info["languages"]).indices, id: \.self) { i in
                    let l = dicts(info["languages"])[i]
                    Text(str(l, "name")).tag(str(l, "tag"))
                }
            }
            Picker(m.t("opt_units"), selection: $units) {
                Text(m.t("opt_metric")).tag("metric")
                Text(m.t("opt_imperial")).tag("imperial")
            }
            TextField(m.t("opt_currency"), text: $currency)
            Picker(m.t("opt_default_template"), selection: $template) {
                Text("—").tag("")
                ForEach(templates, id: \.self) { Text($0).tag($0) }
            }
            Stepper("\(m.t("opt_autosave")): \(autosave)", value: $autosave, in: 0...3600, step: 5)
            GroupBox(m.t("opt_models")) {
                VStack(alignment: .leading) {
                    Picker(m.t("diffuse_model"), selection: $diffuse) { ForEach(Self.diffuseModels, id: \.self) { Text($0).tag($0) } }
                    Picker(m.t("iam_model"), selection: $iam) { ForEach(Self.iamModels, id: \.self) { Text($0).tag($0) } }
                    Picker(m.t("cell_temp_model"), selection: $cellTemperature) { ForEach(Self.cellModels, id: \.self) { Text($0).tag($0) } }
                }
            }
            Text(m.t("opt_library_folders"))
            TextEditor(text: $folders).font(.body.monospaced()).frame(height: 56)
            TextField(m.t("opt_shared_library"), text: $sharedPath)
            Toggle(m.t("opt_shared_writable"), isOn: $sharedWritable).disabled(sharedPath.trimmingCharacters(in: .whitespaces).isEmpty)
            Picker(m.t("opt_diagnostics"), selection: $diagnostics) {
                Text(m.t("opt_diag_off")).tag("off")
                Text(m.t("opt_diag_errors")).tag("errors")
                Text(m.t("opt_diag_verbose")).tag("verbose")
            }
            HStack {
                Toggle(m.t("diag_include_customer"), isOn: $includeCustomer)
                Button(m.t("diag_export")) { m.exportDiagnostics(includeCustomer: includeCustomer) }
            }
            HStack {
                Button(m.t("cancel")) { dismiss() }
                Button(m.t("apply")) { if m.saveOptions(payload()) { dismiss() } }.keyboardShortcut(.defaultAction)
            }
        }
        .padding(18).frame(width: 520)
        .onAppear(perform: load)
    }

    private func load() {
        info = m.uiSettings()
        let s = info["settings"] as? JSONDict ?? [:]
        language = str(s, "language"); units = str(s, "unit_system"); currency = str(s, "currency")
        template = str(s, "default_template"); autosave = Int(num(s, "autosave_interval_s", 60))
        let models = s["default_models"] as? JSONDict ?? [:]
        diffuse = (models["diffuse_model"] as? String) ?? "weather"
        iam = ((models["iam"] as? JSONDict)?["type"] as? String) ?? "physical"
        cellTemperature = ((models["cell_temperature"] as? JSONDict)?["type"] as? String) ?? "faiman"
        folders = ((s["library_folders"] as? [String]) ?? []).joined(separator: "\n")
        sharedPath = str(s, "shared_library_path"); sharedWritable = s["shared_library_writable"] as? Bool ?? false
        diagnostics = str(s, "diagnostics_level")
        templates = dicts((try? Core.invokeJSON("report_template_list", [:]))?["templates"]).map { str($0, "name") }
    }

    private func payload() -> JSONDict {
        let models: JSONDict = ["diffuse_model": diffuse, "iam": ["type": iam], "cell_temperature": ["type": cellTemperature]]
        let shared = sharedPath.trimmingCharacters(in: .whitespaces)
        return [
            "language": language, "unit_system": units,
            "currency": currency.trimmingCharacters(in: .whitespaces).isEmpty ? NSNull() : currency,
            "default_template": template.isEmpty ? NSNull() : template,
            "autosave_interval_s": autosave, "default_models": models,
            "library_folders": folders.split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty },
            "shared_library_path": shared.isEmpty ? NSNull() : shared, "shared_library_writable": sharedWritable && !shared.isEmpty,
            "diagnostics_level": diagnostics,
        ]
    }
}

/// Projects that were open when SolarCraft last stopped abnormally (PRJ-007). The project file is always at
/// its last committed state; autosave snapshots are offered as earlier states.
struct RecoverySheet: View {
    @EnvironmentObject var m: AppModel
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(m.t("rec_title")).font(.headline)
            Text(m.t("rec_intro"))
            if m.recoveries.isEmpty { Text(m.t("rec_none")).foregroundStyle(.secondary) }
            ForEach(m.recoveries.indices, id: \.self) { i in
                let r = m.recoveries[i]
                let change = r["last_change"] as? JSONDict ?? [:]
                let snaps = dicts(r["snapshots"])
                GroupBox {
                    VStack(alignment: .leading, spacing: 6) {
                        Text(URL(fileURLWithPath: str(r, "project")).lastPathComponent).bold()
                        Text("\(m.t("rec_last_change")): \(str(change, "op"))").foregroundStyle(.secondary)
                        HStack {
                            Button(m.t("rec_keep")) { m.recoveryRestore(str(r, "session"), snapshot: nil, project: str(r, "project")) }.disabled(r["exists"] as? Bool == false)
                            if let newest = snaps.first {
                                Button(m.t("rec_snapshot")) { m.recoveryRestore(str(r, "session"), snapshot: str(newest, "id"), project: str(r, "project")) }
                            }
                            Button(m.t("rec_discard")) { m.recoveryDiscard(str(r, "session")) }
                        }
                    }
                }
            }
            HStack { Spacer(); Button(m.t("cancel")) { dismiss() } }
        }
        .padding(18).frame(width: 520)
    }
}
