// SPDX-License-Identifier: GPL-3.0-or-later
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using System;
using System.Collections.Generic;
using System.Linq;
using System.Text.Json.Nodes;
using System.Threading.Tasks;
using Windows.Storage.Pickers;

namespace SolarCraft;

public sealed partial class MainWindow
{
    private void AddConsumerLoads(Panel parent)
    {
        var rows = Arr(_project?["consumer_loads"]);
        var panel = new StackPanel { Spacing = 8 };
        var select = AdvancedList(panel, rows, T("consumer_loads"), EditConsumerLoad,
            next => SetSection("consumer_loads", next));
        if (rows.Count > 0)
        {
            panel.Children.Add(Table([T("consumer_loads"), T("load_profile"), T("annual_kwh")],
                rows.Select(row => (IList<string>)new[] {
                    S(row, "name"), S(row?["profile"], "kind") == "series"
                        ? S(row?["profile"], "name") : T("profile_" + S(row?["profile"], "profile")),
                    F(N(row, "annual_kwh"), 1),
                }), 8));
            panel.Children.Add(Btn(T("import_load"), async () =>
            {
                var index = select.SelectedIndex;
                if (index < 0) return;
                var consumer = S(rows[index], "id");
                var file = _file;
                var picker = new FileOpenPicker();
                picker.FileTypeFilter.Add(".csv");
                picker.FileTypeFilter.Add(".txt");
                InitPicker(picker);
                var source = await picker.PickSingleFileAsync();
                if (source is not null && file == _file && Try(() =>
                    Api.Invoke("import_load", new { file, source = source.Path, consumer }))) Reload();
            }));
        }
        parent.Children.Add(new Expander { Header = T("consumer_loads"), Content = panel, IsExpanded = rows.Count > 0 });
        IssuesInto(parent, x => x.StartsWith("/consumer_loads"));
    }

    private Task<JsonObject?> EditConsumerLoad(JsonNode? current)
    {
        var panel = new StackPanel { Spacing = 8 };
        var name = new TextBox { Header = T("consumer_name"), Text = S(current, "name") };
        var saved = current?["profile"];
        var savedSeries = S(saved, "kind") == "series";
        var kinds = new List<string> { "residential", "office", "retail", "flat" };
        if (savedSeries) kinds.Add("series");
        var profile = Combo(T("load_profile"), kinds.Select(kind => (kind, T("profile_" + kind))).ToList(),
            savedSeries ? "series" : (S(saved, "profile") is "" ? "flat" : S(saved, "profile")));
        var annual = Num(T("annual_kwh"), N(current, "annual_kwh", 1000));
        annual.IsEnabled = Sel(profile) != "series";
        profile.SelectionChanged += (_, _) => annual.IsEnabled = Sel(profile) != "series";
        panel.Children.Add(name);
        panel.Children.Add(profile);
        panel.Children.Add(annual);
        return AdvancedDialog(T("consumer_loads"), panel, () =>
        {
            if (string.IsNullOrWhiteSpace(name.Text) || annual.Value < 0) throw new ArgumentException(T("consumer_name"));
            return new JsonObject {
                ["id"] = current is null ? Guid.NewGuid().ToString() : S(current, "id"),
                ["name"] = name.Text.Trim(),
                ["profile"] = Sel(profile) == "series" ? saved?.DeepClone()
                    : new JsonObject { ["kind"] = "synthetic", ["profile"] = Sel(profile) },
                ["annual_kwh"] = Sel(profile) == "series" ? N(current, "annual_kwh") : annual.Value,
            };
        });
    }

    private (StackPanel Panel, Func<bool, bool, JsonObject?> Read) MeteringTermsEditor(JsonNode? source)
    {
        var panel = new StackPanel { Spacing = 8 };
        var period = Combo(T("metering_period"), [("monthly", T("metering_monthly")), ("annual", T("metering_annual"))],
            S(source, "period") == "annual" ? "annual" : "monthly");
        var rollover = new CheckBox { Content = T("metering_rollover"), IsChecked = source?["rollover"]?.GetValue<bool>() == true };
        panel.Children.Add(Row(period, rollover));
        var cap = source?["credit_cap"];
        var capChoices = new List<(string, string)> { ("none", T("gs_none")), ("bank_kwh", T("metering_cap_kwh")),
            ("production_percent", T("metering_cap_pv_pct")) };
        if (S(cap, "kind") == "archived_load_percent") capChoices.Add(("archived_load_percent", T("metering_cap_archived_load")));
        var capKind = Combo(T("metering_cap"), capChoices, S(cap, "kind") is "" ? "none" : S(cap, "kind"));
        var capValue = Num(T("metering_value"), N(cap, "kwh", N(cap, "percent", N(cap, "value"))));
        var minimum = source?["minimum"];
        var minimumKind = Combo(T("metering_minimum"), [("none", T("gs_none")), ("annual_charge", T("metering_annual_charge")),
            ("monthly_kwh", T("metering_monthly_kwh"))], S(minimum, "kind") is "" ? "none" : S(minimum, "kind"));
        var minimumValue = Num(T("metering_value"), N(minimum, "amount", N(minimum, "kwh")));
        void UpdateLimits()
        {
            capValue.IsEnabled = Sel(capKind) != "none";
            minimumValue.IsEnabled = Sel(minimumKind) != "none";
        }
        capKind.SelectionChanged += (_, _) => UpdateLimits();
        minimumKind.SelectionChanged += (_, _) => UpdateLimits();
        UpdateLimits();
        panel.Children.Add(Row(capKind, capValue));
        panel.Children.Add(Row(minimumKind, minimumValue));
        JsonObject? Read(bool changedPrice, bool required)
        {
            if (!required && source is null && Sel(period) != "annual" && rollover.IsChecked != true
                && Sel(capKind) == "none" && Sel(minimumKind) == "none") return null;
            var terms = source?.DeepClone() as JsonObject ?? new JsonObject();
            terms["period"] = Sel(period);
            terms["rollover"] = rollover.IsChecked == true;
            if (changedPrice || terms["zone_rates"] is null) terms["zone_rates"] = new JsonArray();
            terms["credit_cap"] = Sel(capKind) switch {
                "bank_kwh" => new JsonObject { ["kind"] = "bank_kwh", ["kwh"] = capValue.Value },
                "production_percent" => new JsonObject { ["kind"] = "production_percent", ["percent"] = capValue.Value },
                "archived_load_percent" => new JsonObject { ["kind"] = "archived_load_percent", ["value"] = capValue.Value },
                _ => null,
            };
            terms["minimum"] = Sel(minimumKind) switch {
                "annual_charge" => new JsonObject { ["kind"] = "annual_charge", ["amount"] = minimumValue.Value },
                "monthly_kwh" => new JsonObject { ["kind"] = "monthly_kwh", ["kwh"] = minimumValue.Value },
                _ => null,
            };
            return terms;
        }
        return (panel, Read);
    }

    private static JsonObject? DemandMinimumValue(JsonNode? saved, double amount, bool changedPrice)
    {
        if (amount == 0) return null;
        var rule = !changedPrice && N(saved, "annual_charge") == amount
            ? saved?.DeepClone() as JsonObject ?? new JsonObject() : new JsonObject();
        rule["annual_charge"] = amount;
        return rule;
    }

    private void AddConsumerRates(Panel parent, JsonNode? tariff)
    {
        var rows = Arr(tariff?["consumer_rates"]);
        var panel = new StackPanel { Spacing = 8 };
        panel.Children.Add(Note(T("consumer_export_hint")));
        AdvancedList(panel, rows, T("consumer_tariffs"), current => EditConsumerRate(current, N(tariff, "import_price")),
            next =>
            {
                var updated = (JsonObject)tariff!.DeepClone();
                updated["consumer_rates"] = next;
                SetSection("tariff", updated);
            });
        parent.Children.Add(new Expander { Header = T("consumer_tariffs"), Content = panel, IsExpanded = rows.Count > 0 });
        IssuesInto(parent, x => x.StartsWith("/tariff/consumer_rates") || x.StartsWith("/tariff/net_metering"));
    }

    private Task<JsonObject?> EditConsumerRate(JsonNode? current, double defaultPrice)
    {
        var panel = new StackPanel { Spacing = 8 };
        var choices = new List<(string, string)> { ("electric_vehicles", T("ev_page")), ("heating", T("heat_page")) };
        choices.AddRange(Arr(_project?["consumer_loads"]).Select(load => ("custom:" + S(load, "id"), S(load, "name"))));
        var target = current?["consumer"];
        var key = target is JsonObject custom ? "custom:" + S(custom, "custom") : S(current, "consumer");
        var consumer = Combo(T("consumer_name"), choices, key.Length == 0 ? "electric_vehicles" : key);
        var name = new TextBox { Header = T("tariff"), Text = S(current, "name") };
        var price = Num(T("import_price"), N(current, "import_price", defaultPrice));
        var fixedCharge = Num(T("fixed_monthly"), N(current, "fixed_per_month"));
        var demandCharge = Num(T("demand_charge"), N(current, "demand_charge_per_kw_month"));
        var minimum = Num(T("demand_annual_minimum"), N(current?["demand_minimum"], "annual_charge"));
        foreach (var field in new UIElement[] { consumer, name, price, fixedCharge, demandCharge }) panel.Children.Add(field);
        var savedNet = current?["net_metering"];
        var useNet = new ToggleSwitch { Header = T("net_metering"), IsOn = savedNet is not null };
        var share = Num(T("consumer_export_share"), N(savedNet, "export_share_pct"));
        var payout = Num(T("export_price"), N(savedNet, "surplus_price"));
        var editor = MeteringTermsEditor(savedNet?["terms"]);
        editor.Panel.Children.Insert(0, Row(share, payout));
        void ShowSettlement()
        {
            editor.Panel.Visibility = useNet.IsOn ? Visibility.Visible : Visibility.Collapsed;
            minimum.Visibility = useNet.IsOn ? Visibility.Collapsed : Visibility.Visible;
        }
        useNet.Toggled += (_, _) => ShowSettlement();
        ShowSettlement();
        panel.Children.Add(minimum);
        panel.Children.Add(useNet);
        panel.Children.Add(editor.Panel);
        return AdvancedDialog(T("consumer_tariffs"), panel, () =>
        {
            var rate = current?.DeepClone() as JsonObject ?? new JsonObject();
            var selected = Sel(consumer);
            var changed = current is not null && price.Value != N(current, "import_price");
            if (changed)
            {
                rate.Remove("zones");
                rate.Remove("catalog_ref");
            }
            rate["consumer"] = selected.StartsWith("custom:", StringComparison.Ordinal)
                ? new JsonObject { ["custom"] = selected[7..] } : JsonValue.Create(selected);
            rate["name"] = string.IsNullOrWhiteSpace(name.Text)
                ? choices.First(choice => choice.Item1 == selected).Item2 : name.Text.Trim();
            rate["import_price"] = price.Value;
            rate["fixed_per_month"] = fixedCharge.Value;
            rate["demand_charge_per_kw_month"] = demandCharge.Value;
            if (!useNet.IsOn) rate["demand_minimum"] = DemandMinimumValue(current?["demand_minimum"], minimum.Value, changed);
            rate["net_metering"] = useNet.IsOn ? new JsonObject {
                ["export_share_pct"] = share.Value, ["surplus_price"] = payout.Value,
                ["terms"] = editor.Read(changed, true),
            } : null;
            return rate;
        });
    }
}
