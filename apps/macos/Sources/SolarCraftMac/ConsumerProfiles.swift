// SPDX-License-Identifier: GPL-3.0-or-later
import SwiftUI

struct ConsumerProfilesControls: View {
    @EnvironmentObject var m: AppModel
    @State private var draft: ConsumerProfileDraft?
    private var rows: [JSONDict] { dicts(m.raw["consumer_loads"]) }

    var body: some View {
        GroupBox(m.t("consumer_loads")) {
            VStack(alignment: .leading, spacing: 10) {
                ForEach(rows.indices, id: \.self) { index in
                    let row = rows[index]
                    HStack {
                        VStack(alignment: .leading) {
                            Text(str(row, "name"))
                            Text("\(fmt(num(row, "annual_kwh"), 1)) kWh").foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button(m.t("advanced_edit")) { draft = ConsumerProfileDraft(index: index, saved: row) }
                        Button(m.t("import_load")) { m.importLoad(consumer: str(row, "id")) }
                        Button(m.t("remove")) {
                            var next = rows
                            next.remove(at: index)
                            m.setSection("consumer_loads", next)
                        }
                    }
                }
                Button(m.t("advanced_add")) { draft = ConsumerProfileDraft(index: nil, saved: [:]) }
                IssueList(issues: m.issues.filter { $0.pointer.hasPrefix("/consumer_loads") }
                    .map { ["severity": $0.severity, "message": $0.message] })
            }
        }
        .sheet(item: $draft) { draft in
            ConsumerProfileEditor(draft: draft) { value in
                var next = rows
                if let index = draft.index { next[index] = value } else { next.append(value) }
                m.setSection("consumer_loads", next)
            }.environmentObject(m)
        }
    }
}

private struct ConsumerProfileDraft: Identifiable {
    let id = UUID()
    let index: Int?
    let saved: JSONDict
}

private struct ConsumerProfileEditor: View {
    @EnvironmentObject var m: AppModel
    @Environment(\.dismiss) private var dismiss
    let draft: ConsumerProfileDraft
    let save: (JSONDict) -> Void
    @State private var name = ""
    @State private var profile = "flat"
    @State private var annual = 1000.0
    private var savedProfile: JSONDict { draft.saved["profile"] as? JSONDict ?? [:] }
    private var hasSeries: Bool { str(savedProfile, "kind") == "series" }

    var body: some View {
        Form {
            TextField(m.t("consumer_name"), text: $name)
            Picker(m.t("load_profile"), selection: $profile) {
                ForEach(["residential", "office", "retail", "flat"], id: \.self) { Text(m.t("profile_" + $0)).tag($0) }
                if hasSeries { Text(m.t("profile_series")).tag("series") }
            }
            if profile == "series" { Text(str(savedProfile, "name")) }
            else { NumField(label: m.t("annual_kwh"), value: $annual) }
            HStack {
                Button(m.t("cancel")) { dismiss() }
                Button(m.t("apply")) {
                    save([
                        "id": draft.index == nil ? UUID().uuidString : str(draft.saved, "id"),
                        "name": name.trimmingCharacters(in: .whitespacesAndNewlines),
                        "profile": profile == "series" ? savedProfile : ["kind": "synthetic", "profile": profile],
                        "annual_kwh": profile == "series" ? num(draft.saved, "annual_kwh") : annual,
                    ])
                    dismiss()
                }.disabled(name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || annual < 0)
            }
        }.padding(18).frame(width: 440)
        .onAppear {
            name = str(draft.saved, "name")
            profile = hasSeries ? "series" : (savedProfile["profile"] as? String ?? "flat")
            annual = num(draft.saved, "annual_kwh", 1000)
        }
    }
}
