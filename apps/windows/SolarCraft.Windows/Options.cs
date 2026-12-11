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

/// <summary>Per-user options (PRJ-018), autosave and crash recovery (PRJ-007), support bundle (CAT-012).
/// Everything is validated and stored by the core (`ui_settings`, `set_ui_settings`, `autosave_*`, `recovery_*`, `diagnostics`).</summary>
public sealed partial class MainWindow
{
    private string? _autosaveSession;
    private DispatcherTimer? _autosaveTimer;

    private static readonly string[] DiffuseModels = { "weather", "erbs", "orgill_hollands", "reindl", "reindl_full", "boland", "brl", "disc", "dirint", "louche", "erbs_driesse" };
    private static readonly string[] IamModels = { "physical", "ashrae", "martin_ruiz" };
    private static readonly string[] CellModels = { "faiman", "noct", "pvsyst", "sandia" };

    /// <summary>Language from the options when the user chose one, else the system language.</summary>
    private static string UiLanguage()
    {
        try
        {
            var saved = Api.Invoke("ui_settings");
            if (saved?["saved_keys"]?.AsArray().Any(k => k?.GetValue<string>() == "language") == true) return S(saved["settings"], "language");
        }
        catch (Exception) { /* fall back to the system language */ }
        return System.Globalization.CultureInfo.CurrentUICulture.Name;
    }

    private async void OnOptions(object sender, RoutedEventArgs e)
    {
        JsonNode? info;
        try { info = Api.Invoke("ui_settings"); } catch (Exception ex) { ShowError(ex.Message); return; }
        var s = info?["settings"];
        var panel = new StackPanel { Spacing = 8, Width = 460 };
        var language = Combo(T("language"), Arr(info?["languages"]).Select(l => (S(l, "tag"), S(l, "name"))).ToList(), S(s, "language"));
        var units = Combo(T("opt_units"), [("metric", T("opt_metric")), ("imperial", T("opt_imperial"))], S(s, "unit_system"));
        var currency = new TextBox { Header = T("opt_currency"), Text = S(s, "currency"), MaxLength = 3, Width = 120, HorizontalAlignment = HorizontalAlignment.Left };
        var templates = new List<(string, string)> { ("", "—") };
        try { templates.AddRange(Arr(Api.Invoke("report_template_list")?["templates"]).Select(t => (S(t, "name"), S(t, "name")))); } catch (Exception) { }
        var template = Combo(T("opt_default_template"), templates, S(s, "default_template"));
        var autosave = Num(T("opt_autosave"), N(s, "autosave_interval_s", 60));
        var models = s?["default_models"];
        var diffuse = Combo(T("diffuse_model"), DiffuseModels.Select(m => (m, m)).ToList(), S(models, "diffuse_model") is "" ? "weather" : S(models, "diffuse_model"));
        var iam = Combo(T("iam_model"), IamModels.Select(m => (m, m)).ToList(), S(models?["iam"], "type") is "" ? "physical" : S(models?["iam"], "type"));
        var cell = Combo(T("cell_temp_model"), CellModels.Select(m => (m, m)).ToList(), S(models?["cell_temperature"], "type") is "" ? "faiman" : S(models?["cell_temperature"], "type"));
        var folders = new TextBox { Header = T("opt_library_folders"), AcceptsReturn = true, Height = 72, Text = string.Join("\n", Arr(s?["library_folders"]).Select(f => f?.GetValue<string>() ?? "")) };
        var shared = new TextBox { Header = T("opt_shared_library"), Text = S(s, "shared_library_path") };
        var writable = new CheckBox { Content = T("opt_shared_writable"), IsChecked = s?["shared_library_writable"]?.GetValue<bool>() == true };
        var diagnostics = Combo(T("opt_diagnostics"), [("off", T("opt_diag_off")), ("errors", T("opt_diag_errors")), ("verbose", T("opt_diag_verbose"))], S(s, "diagnostics_level"));
        var includeCustomer = new CheckBox { Content = T("diag_include_customer") };
        var export = Btn(T("diag_export"), () => _ = ExportDiagnostics(includeCustomer.IsChecked == true));
        foreach (UIElement x in new UIElement[] { language, units, currency, template, autosave, diffuse, iam, cell, folders, shared, writable, diagnostics, includeCustomer, export }) panel.Children.Add(x);
        var dlg = new ContentDialog { Title = T("opt_title"), Content = new ScrollViewer { Content = panel, MaxHeight = 560 }, PrimaryButtonText = T("apply"), CloseButtonText = T("cancel"), XamlRoot = Content.XamlRoot };
        if (await dlg.ShowAsync() != ContentDialogResult.Primary) return;
        var sharedPath = shared.Text.Trim();
        var payload = new JsonObject
        {
            ["language"] = Sel(language), ["unit_system"] = Sel(units),
            ["currency"] = currency.Text.Trim() is { Length: > 0 } c ? c : null,
            ["default_template"] = Sel(template) is { Length: > 0 } t ? t : null,
            ["autosave_interval_s"] = (int)autosave.Value,
            ["default_models"] = new JsonObject { ["diffuse_model"] = Sel(diffuse), ["iam"] = new JsonObject { ["type"] = Sel(iam) }, ["cell_temperature"] = new JsonObject { ["type"] = Sel(cell) } },
            ["library_folders"] = new JsonArray(folders.Text.Split('\n').Select(f => f.Trim()).Where(f => f.Length > 0).Select(f => (JsonNode)JsonValue.Create(f)!).ToArray()),
            ["shared_library_path"] = sharedPath.Length > 0 ? sharedPath : null, ["shared_library_writable"] = sharedPath.Length > 0 && writable.IsChecked == true,
            ["diagnostics_level"] = Sel(diagnostics),
        };
        if (Try(() => Api.Invoke("set_ui_settings", payload))) { ShowInfo(T("opt_saved")); StartAutosave(); }
    }

    private async Task ExportDiagnostics(bool includeCustomer)
    {
        var picker = new FileSavePicker { SuggestedFileName = "solarcraft-support" };
        picker.FileTypeChoices.Add("ZIP", new List<string> { ".zip" });
        InitPicker(picker);
        var f = await picker.PickSaveFileAsync();
        if (f is null) return;
        var file = _file;
        if (Try(() => Api.Invoke("diagnostics", new { output = f.Path, file, include_customer_data = includeCustomer, overwrite = true }))) ShowInfo(T("diag_done"));
    }

    /// <summary>One autosave session per open project; the timer follows the interval from the options (0 = off).</summary>
    private void StartAutosave()
    {
        CloseAutosave();
        if (_file is null) return;
        try
        {
            var r = Api.Invoke("autosave_session_open", new { file = _file });
            _autosaveSession = S(r, "session");
            var interval = N(r, "autosave_interval_s", 60);
            if (interval <= 0) return;
            _autosaveTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(interval) };
            _autosaveTimer.Tick += (_, _) => { try { if (_autosaveSession is not null) Api.Invoke("autosave_tick", new { session = _autosaveSession }); } catch (Exception) { /* a missed snapshot is not an error */ } };
            _autosaveTimer.Start();
        }
        catch (Exception) { /* autosave is a safety net; the project file is already durable */ }
    }

    private void CloseAutosave()
    {
        _autosaveTimer?.Stop(); _autosaveTimer = null;
        if (_autosaveSession is not null) { try { Api.Invoke("autosave_session_close", new { session = _autosaveSession }); } catch (Exception) { } }
        _autosaveSession = null;
    }

    /// <summary>After an unclean exit: confirm each project's last saved state, restore an autosave snapshot, or dismiss.</summary>
    private async void CheckRecovery()
    {
        try { Api.Invoke("app_data_migrate"); } catch (Exception) { /* a newer layout is reported by Options and the support bundle */ }
        JsonArray rows;
        try { rows = Arr(Api.Invoke("recovery_list")?["recoverable"]); } catch (Exception) { return; }
        foreach (var r in rows)
        {
            var panel = new StackPanel { Spacing = 6 };
            panel.Children.Add(new TextBlock { Text = T("rec_intro"), TextWrapping = TextWrapping.Wrap });
            panel.Children.Add(new TextBlock { Text = System.IO.Path.GetFileName(S(r, "project")), FontWeight = Microsoft.UI.Text.FontWeights.SemiBold });
            panel.Children.Add(Note($"{T("rec_last_change")}: {S(r?["last_change"], "op")}"));
            var snaps = Arr(r?["snapshots"]);
            var dlg = new ContentDialog { Title = T("rec_title"), Content = panel, PrimaryButtonText = T("rec_keep"), CloseButtonText = T("rec_discard"), XamlRoot = Content.XamlRoot,
                IsPrimaryButtonEnabled = r?["exists"]?.GetValue<bool>() != false };
            if (snaps.Count > 0) dlg.SecondaryButtonText = T("rec_snapshot");
            var session = S(r, "session");
            switch (await dlg.ShowAsync())
            {
                case ContentDialogResult.Primary:
                    if (Try(() => Api.Invoke("recovery_restore", new { session }))) Open(S(r, "project"));
                    break;
                case ContentDialogResult.Secondary:
                    if (Try(() => Api.Invoke("recovery_restore", new { session, snapshot = S(snaps[0], "id") }))) ShowInfo(T("rec_snapshot"));
                    break;
                default:
                    Try(() => Api.Invoke("recovery_discard", new { session }));
                    break;
            }
        }
    }
}
