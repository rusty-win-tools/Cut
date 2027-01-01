using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using System.Text.Json;
using Windows.ApplicationModel.DataTransfer;
using Windows.Media.Core;
using Windows.Media.Editing;
using Windows.Media.Playback;
using Windows.Storage;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private sealed record PartRow(int Index, int Sentence, long Output, string OutputTime, long Gap, string Time, string End,
        string Text, string Original, bool Removed, bool Protected, bool Estimated)
    {
        public string Display => $"{(Removed ? "CUT" : "Keep")}   {Time}   ·   #{Sentence}{(Estimated ? " ~" : "")}{(Protected ? " · Gap kept" : "")}   {Text}";
    }

    private sealed record MapRow(long Position, string Action, string From, string To, string Start, string End);

    private readonly DispatcherTimer mapClock = new() { Interval = TimeSpan.FromMilliseconds(150) };
    private readonly DispatcherTimer cutScrub = new() { Interval = TimeSpan.FromMilliseconds(140) };
    private MediaComposition? composition;
    private MediaSource? cutSource;
    private MediaPlayer? cutPlayer;
    private bool cutClosed;

    private void ReleasePreview()
    {
        mapClock.Stop();
        cutScrub.Stop();
        if (cutPlayer != null) { cutPlayer.Pause(); cutPlayer.Source = null; }
        cutSource?.Dispose();
        cutSource = null;
        composition = null;
    }

    partial void OnPreviewClosed()
    {
        cutClosed = true;
        ReleasePreview();
        cutPlayer?.Dispose();
    }

    private static StackPanel CutPanel(params UIElement[] elements)
    {
        var panel = new StackPanel { Spacing = 10 };
        foreach (var element in elements) panel.Children.Add(element);
        return panel;
    }

    private static Grid PartColumns(PartRow? row)
    {
        bool header = row == null;
        string status = header ? "Edit" : row?.Removed == true ? "Cut" : "Keep";
        string number = row == null ? "Sentence" : $"{row.Sentence}{(row.Estimated ? " ~" : "")}";
        string output = row == null ? "Output" : row.Removed ? "–" : row.OutputTime;
        return RustyUi.Cells((RustyUi.Cell(status, muted: header), .7), (RustyUi.Cell(number, true, header), 1.05),
            (RustyUi.Cell(row?.Time ?? "Source", true, header), 1.4), (RustyUi.Cell(output, true, header), 1.4));
    }

    private static StackPanel TranscriptRow(PartRow row)
    {
        var caption = RustyUi.Cell(row.Text, muted: row.Removed);
        caption.TextWrapping = TextWrapping.Wrap;
        caption.MaxLines = 3;
        var panel = CutPanel(PartColumns(row), caption);
        panel.Spacing = 4;
        if (row.Protected) panel.Children.Add(Caption("Gap kept"));
        AutomationProperties.SetName(panel, row.Display);
        return panel;
    }

    private static StackPanel CutTable(Grid headings, ListView rows)
    {
        var header = RustyUi.Inset(headings);
        header.Padding = new Thickness(12, 5, 14, 5);
        var table = CutPanel(header, rows);
        table.Spacing = 2;
        return table;
    }

    private static ListView CutList<T>(string label, Func<T, FrameworkElement> display)
    {
        var list = new ListView
        {
            MaxHeight = 404, ItemContainerStyle = StyleFor("ResultItem"),
            SelectionMode = ListViewSelectionMode.Single
        };
        list.ContainerContentChanging += (_, args) =>
        {
            if (args.InRecycleQueue || args.Item is not T row) return;
            args.ItemContainer.Content = display(row);
            args.Handled = true;
        };
        AutomationProperties.SetName(list, label);
        return list;
    }

    private static Grid WithActions(FrameworkElement content, FrameworkElement actions)
    {
        var line = RustyUi.Cells((content, 1), (actions, 1));
        line.ColumnDefinitions[1].Width = GridLength.Auto;
        return line;
    }

    private static TextBlock CutHint(string message)
    {
        var hint = Caption(message);
        hint.TextWrapping = TextWrapping.Wrap;
        hint.TextTrimming = TextTrimming.None;
        return hint;
    }

    private void BuildPages()
    {
        var heading = Heading("");
        heading.TextTrimming = TextTrimming.CharacterEllipsis;
        var unsaved = RustyUi.Badge("Unsaved");
        unsaved.Visibility = Visibility.Collapsed;
        var videoInfo = CutHint("");
        var totals = CutHint("");
        var intro = RustyUi.Empty("\uE8BD", "Drop a transcript or project here",
            "Open an SRT, VTT or .cut.json file (Ctrl+O). Drop a video with its captions or attach it separately (Ctrl+M). Projects never open media automatically.");
        var attachedInfo = CutHint("");
        attachedInfo.Visibility = Visibility.Collapsed;
        var transcriptBody = new Grid { Visibility = Visibility.Collapsed };
        var selection = new Grid();
        var emptySelection = RustyUi.Empty("\uE8BD", "Select a part", "Choose a transcript part to cut, restore or correct it.");
        var noMatches = RustyUi.Empty("\uE721", "No matching parts", "Change your search or turn off Cut only to show more parts.");
        var search = new TextBox { PlaceholderText = "Find original or edited words  ·  Ctrl+F", MaxLength = 256 };
        AutomationProperties.SetName(search, "Search transcript");
        var cutOnly = new CheckBox { Content = "Cut only" };
        var transcript = CutList<PartRow>("Transcript parts", TranscriptRow);
        var partTable = CutTable(PartColumns(null), transcript);
        var range = CutHint("");
        var backParts = IconButton("\uE76B", "Previous transcript page");
        var moreParts = IconButton("\uE76C", "Next transcript page");
        var transcriptPages = RustyUi.Toolbar(backParts, moreParts);
        var details = Heading("Select a part");
        var partTiming = CutHint("");
        var original = new TextBlock { IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap };
        var wording = new TextBox { Header = "Corrected caption", MaxLength = 4096, TextWrapping = TextWrapping.Wrap, MinHeight = 96, MaxHeight = 214 };
        var protect = new CheckBox { Content = "Keep the gap before this part" };
        var toggleSentence = new Button { Style = StyleFor("AccentButtonStyle") };
        var togglePart = new Button();
        var partHint = CutHint("Caption corrections do not change the recorded speech.");
        var headline = Heading("Pause edits");
        var shorten = new CheckBox { Content = "Shorten long inter-caption gaps" };
        var threshold = new NumberBox { Header = "Threshold (ms)", Minimum = 500, Maximum = 30000, Value = 1500, SmallChange = 100, SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact };
        var retain = new NumberBox { Header = "Retain (ms)", Minimum = 0, Maximum = 29999, Value = 300, SmallChange = 50, SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact };
        var map = CutList<MapRow>("Source to output timeline", SourceInterval);
        var backMap = IconButton("\uE76B", "Previous source map page");
        var moreMap = IconButton("\uE76C", "Next source map page");
        var mapPages = RustyUi.Toolbar(backMap, moreMap);
        var ribbon = new Grid { Height = 18, CornerRadius = new CornerRadius(5) };
        AutomationProperties.SetName(ribbon, "Original timeline: teal kept, red cut, gold shortened gap");
        var mapInfo = CutHint("");
        var mapBody = new Grid { Visibility = Visibility.Collapsed };
        var emptyMap = RustyUi.Empty("\uE9D9", "No source ranges yet",
            "Open a transcript or project to see which sections will be kept, cut or shortened.");
        var preview = new MediaPlayerElement { AutoPlay = false, AreTransportControlsEnabled = true };
        AutomationProperties.SetName(preview, "Edited composition preview");
        var still = new Image { Visibility = Visibility.Collapsed, Stretch = Microsoft.UI.Xaml.Media.Stretch.Uniform };
        AutomationProperties.SetName(still, "Decoded source frame at the edited playhead");
        var screen = new Grid { CornerRadius = new CornerRadius(8), Height = 338, Visibility = Visibility.Collapsed, Children = { preview, still } };
        var previewBody = new Grid { Visibility = Visibility.Collapsed };
        var noPreview = RustyUi.Empty("\uE714", "Nothing to preview",
            "Open a transcript or restore a cut to keep some footage. You can check caption timing without video.");
        var previewActions = new Grid { Visibility = Visibility.Collapsed };
        var fromPart = new Grid();
        var clock = RustyUi.Cell("Open captions to review the edited timeline.", numeric: true);
        clock.TextWrapping = TextWrapping.Wrap;
        var current = new Slider { Minimum = 0, Maximum = 1, IsEnabled = false, StepFrequency = 1, IsThumbToolTipEnabled = false };
        AutomationProperties.SetName(current, "Edited playhead in milliseconds");
        var previewPage = new ScrollViewer();
        var playbackHint = CutHint("Preview the captions alone, or attach a video for picture and sound.");
        var live = new TextBlock { FontSize = 18, TextWrapping = TextWrapping.Wrap, TextAlignment = TextAlignment.Center };
        var captionLine = RustyUi.Inset(new ScrollViewer { Content = live, MinHeight = 27, MaxHeight = 122 });
        var exportInfo = CutHint("No transcript loaded.");
        var exportOptions = new Grid { Visibility = Visibility.Collapsed };
        var noEdit = RustyUi.Empty("\uE74E", "No edit to save", "Open an SRT, VTT or Cut project on the Transcript page first.");
        var exportSettings = new ScrollViewer { Content = new Grid { Children = { noEdit, exportOptions } } };
        var renderInfo = CutHint("Open a transcript and attach the matching local video first.");
        var renderTools = new Grid();
        var attachForRender = new Grid();
        var fileName = new TextBox { Header = "New filename, without extension", Text = "Edited", MaxLength = 160 };
        var format = new ComboBox { Header = "Output", ItemsSource = new[] { "Project · .cut.json", "Retimed SubRip · .srt", "Retimed WebVTT · .vtt" }, SelectedIndex = 0, HorizontalAlignment = HorizontalAlignment.Stretch };
        var receipt = new TextBlock { TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
        var progress = new ProgressBar { Visibility = Visibility.Collapsed, Maximum = 100 };
        var delivery = new Grid { Visibility = Visibility.Collapsed };
        AutomationProperties.SetName(progress, "Render progress");
        var undo = new Button { Content = "Undo", IsEnabled = false };
        var redo = new Button { Content = "Redo", IsEnabled = false };
        var editorPage = new ScrollViewer();
        var pausePage = new ScrollViewer();
        bool loaded = false, dirty = false, pending = false, pendingPauses = false, updating = false, busy = false, rendering = false;
        bool checkingClock = false, attached = false, moving = false, playWhenReady = false;
        int offset = 0, pageSize = 200, matches = 0, mapOffset = 0, mapTotal = 0;
        long previewTime = 0, duration = 0;
        double frameMs = 1000d / 30;
        string? savedFolder = null, savedFile = null;
        string? renderBlock = "Open a transcript and attach the matching local video first.";
        PartRow? selected = null;
        PartRow Part() => selected ?? throw new InvalidOperationException("Select a transcript part first.");
        bool HasChanges() => dirty || pending || pendingPauses;
        void UpdateDirty() => unsaved.Visibility = ShowIf(HasChanges());
        CanClosePreviewAsync = async () =>
        {
            if (busy || rendering) { Notify("Wait for the active command or cancel the render."); return false; }
            return !HasChanges() || await ConfirmAsync("Discard changes?", "Unsaved cuts, captions and pause settings will be lost.", "Discard");
        };

        void Draft()
        {
            if (updating || selected == null) return;
            pending = wording.Text != selected.Text || protect.IsChecked != selected.Protected;
            UpdateDirty();
            partHint.Text = pending ? "Unapplied changes · Apply or reset this part before switching." : "Caption corrections do not change recorded speech.";
        }
        wording.TextChanging += (_, _) => Draft();
        protect.Click += (_, _) => Draft();
        shorten.Click += (_, _) => { pendingPauses = true; UpdateDirty(); };
        foreach (var number in new[] { threshold, retain })
            number.ValueChanged += (_, _) => { if (!updating) { pendingPauses = true; UpdateDirty(); } };

        void Select(PartRow? row)
        {
            updating = true;
            selected = row;
            transcript.SelectedItem = row;
            selection.Visibility = ShowIf(row != null);
            fromPart.Visibility = ShowIf(row != null);
            emptySelection.Visibility = ShowIf(row == null && matches > 0);
            noMatches.Visibility = ShowIf(matches == 0);
            details.Text = row == null ? "Select a part" : $"Sentence {row.Sentence} · Part {row.Index + 1}";
            partTiming.Text = row == null ? "" : $"{row.Time} → {row.End}{(row.Estimated ? " · estimated" : "")}\nOutput: {(row.Removed ? "cut" : row.OutputTime)}";
            original.Text = row?.Original ?? "";
            toggleSentence.Content = row?.Removed == true ? "Restore sentence" : "Cut sentence";
            togglePart.Content = row?.Removed == true ? "Restore part" : "Cut part";
            wording.Text = row?.Text ?? "";
            protect.IsChecked = row?.Protected ?? false;
            protect.Content = row?.Gap > 0 ? $"Keep preceding {row.Gap:N0} ms gap" : "No preceding gap";
            protect.IsEnabled = row?.Gap > 0;
            wording.IsEnabled = row != null;
            partHint.Text = row?.Removed == true ? "Cut from output · Restore this part or its sentence to bring it back." :
                "Caption corrections do not change recorded speech.";
            pending = updating = false;
            UpdateDirty();
        }
        transcript.SelectionChanged += (_, _) =>
        {
            if (updating) return;
            if (pending)
            {
                updating = true;
                transcript.SelectedItem = selected;
                updating = false;
                Notify("Apply or reset the edited caption first.", InfoBarSeverity.Warning);
                return;
            }
            Select(transcript.SelectedItem as PartRow);
        };
        Select(null);

        async Task SearchAsync(int first, int? preferred = null)
        {
            if (pending) throw new InvalidOperationException("Apply or reset the edited caption before searching.");
            var rows = new List<PartRow>();
            if (loaded)
            {
                var result = await CallAsync(new { op = "search", query = search.Text, cut_only = cutOnly.IsChecked == true, offset = first });
                pageSize = result.GetProperty("size").GetInt32();
                matches = result.GetProperty("total").GetInt32();
                if (matches > 0 && first >= matches) { await SearchAsync(0, preferred); return; }
                foreach (var row in result.GetProperty("rows").EnumerateArray())
                {
                    var p = row.GetProperty("part");
                    rows.Add(new PartRow(row.GetProperty("index").GetInt32(), p.GetProperty("sentence").GetInt32(), row.GetProperty("output").GetInt64(),
                        row.GetProperty("outputTime").ToString(), row.GetProperty("gap").GetInt64(),
                        row.GetProperty("time").ToString(), row.GetProperty("end").ToString(), p.GetProperty("text").ToString(), p.GetProperty("original").ToString(),
                        p.GetProperty("removed").GetBoolean(), p.GetProperty("preserve_gap").GetBoolean(), p.GetProperty("estimated").GetBoolean()));
                }
            }
            else matches = 0;
            offset = first;
            range.Text = matches == 0 ? "0 parts" : $"{offset + 1}–{offset + rows.Count} of {matches} parts · ~ estimated boundary";
            partTable.Visibility = ShowIf(rows.Count > 0);
            transcriptPages.Visibility = ShowIf(matches > pageSize);
            backParts.IsEnabled = first > 0;
            moreParts.IsEnabled = first + pageSize < matches;
            updating = true;
            transcript.ItemsSource = rows;
            Select(rows.FirstOrDefault(row => row.Index == preferred) ?? rows.FirstOrDefault());
            if (transcript.SelectedItem != null) transcript.ScrollIntoView(transcript.SelectedItem);
        }

        async Task RefreshAsync(JsonElement state, bool reset = false, bool invalidate = true, bool preserveDraft = false)
        {
            var previous = selected?.Index;
            if (invalidate)
            {
                ReleasePreview();
                playWhenReady = false;
                still.Source = null;
                screen.Visibility = still.Visibility = preview.Visibility = Visibility.Collapsed;
                live.Text = "";
                clock.Text = "Use the playhead to check this edit.";
            }
            if (reset)
            {
                offset = mapOffset = 0;
                previewTime = 0;
                previous = null;
                search.Text = "";
                cutOnly.IsChecked = false;
            }
            loaded = state.GetProperty("loaded").GetBoolean();
            dirty = state.GetProperty("dirty").GetBoolean();
            var video = state.GetProperty("video");
            attached = video.ValueKind == JsonValueKind.Object;
            duration = loaded ? state.GetProperty("duration").GetInt64() : 0;
            frameMs = loaded && attached ? state.GetProperty("frameMs").GetDouble() : 1000d / 30;
            transcriptBody.Visibility = exportOptions.Visibility = ShowIf(loaded);
            intro.Visibility = noEdit.Visibility = ShowIf(!loaded);
            previewBody.Visibility = previewActions.Visibility = ShowIf(duration > 0);
            noPreview.Visibility = ShowIf(duration == 0);
            playbackHint.Text = attached ? "Space to play or pause. Use ← and → to step through frames at the nominal frame rate."
                : "Caption timing only. Use ← and → to step, or attach a video for picture and sound.";
            moving = true;
            previewTime = Math.Clamp(previewTime, 0, Math.Max(0, duration - 1));
            current.Maximum = Math.Max(1, duration - 1);
            current.Value = previewTime;
            current.IsEnabled = duration > 1;
            moving = false;
            ShowSourceRanges(ribbon, loaded ? state.GetProperty("overview").ToString() : "");
            videoInfo.Text = attached
                ? $"Attached · {video.GetProperty("file_name")} · {video.GetProperty("width")} × {video.GetProperty("height")} · {video.GetProperty("duration")} · {video.GetProperty("bytes").GetInt64() / 1_048_576d:N2} MB"
                : loaded && state.GetProperty("expected").ValueKind == JsonValueKind.Object
                    ? $"Reattach {state.GetProperty("expected").GetProperty("file_name")} to preview or render."
                    : "Attach the matching video to preview and render.";
            attachedInfo.Text = videoInfo.Text;
            attachedInfo.Visibility = ShowIf(!loaded && attached);
            heading.Text = loaded ? state.GetProperty("title").ToString() : "";
            ToolTipService.SetToolTip(heading, heading.Text);
            UpdateDirty();
            totals.Text = loaded ? $"{state.GetProperty("parts")} parts   ·   {state.GetProperty("cuts")} cut   ·   {state.GetProperty("gaps")} gaps shortened   ·   {state.GetProperty("original")} → {state.GetProperty("edited")}" : "";
            exportInfo.Text = $"{heading.Text}\n{videoInfo.Text}\n{totals.Text}";
            renderBlock = !loaded || !attached ? "Attach the matching local video to render this edit."
                : duration == 0 ? "Restore a sentence to leave some footage."
                : state.GetProperty("kept").GetInt32() > 512 ? "Rendering supports up to 512 clips. Reduce cuts or shortened gaps."
                : null;
            if (loaded) exportInfo.Text += $"\n{state.GetProperty("removed")} removed · {state.GetProperty("kept")} kept clips";
            renderTools.Visibility = ShowIf(attached);
            attachForRender.Visibility = ShowIf(!attached);
            if (renderBlock != null) renderInfo.Text = renderBlock;
            else
            {
                var size = video.GetProperty("exportSize");
                renderInfo.Text = $"{size[0]} × {size[1]} · H.264 MP4";
            }
            undo.IsEnabled = loaded && state.GetProperty("undo").GetBoolean();
            redo.IsEnabled = loaded && state.GetProperty("redo").GetBoolean();
            if (preserveDraft && (pending || pendingPauses)) return;
            updating = true;
            if (loaded)
            {
                var p = state.GetProperty("pauses");
                shorten.IsChecked = p.GetProperty("enabled").GetBoolean();
                threshold.Value = p.GetProperty("threshold_ms").GetDouble();
                retain.Value = p.GetProperty("retain_ms").GetDouble();
                headline.Text = $"Pause edits · {state.GetProperty("kept")} kept clips";
            }
            else { shorten.IsChecked = false; threshold.Value = 1500; retain.Value = 300; headline.Text = "Pause edits"; }
            pending = pendingPauses = updating = false;
            await SearchAsync(offset, previous);
            if (pausePage.Visibility == Visibility.Visible) await SourceMapAsync(mapOffset);
        }

        async Task CommitAsync()
        {
            JsonElement? latest = null;
            if (pending)
            {
                latest = await CallAsync(new { op = "update", index = Part().Index, text = wording.Text, protect = protect.IsChecked == true });
                pending = false;
                dirty = latest.Value.GetProperty("dirty").GetBoolean();
            }
            if (pendingPauses)
            {
                if (!double.IsFinite(threshold.Value) || !double.IsFinite(retain.Value)) throw new InvalidOperationException("Enter both pause values.");
                latest = await CallAsync(new
                {
                    op = "pauses", settings = new { enabled = shorten.IsChecked == true, threshold_ms = (int)threshold.Value, retain_ms = (int)retain.Value }
                });
                pendingPauses = false;
            }
            if (latest.HasValue) await RefreshAsync(latest.Value);
        }
        async Task RunAsync(Func<Task> work)
        {
            if (busy || rendering) throw new InvalidOperationException("Finish the current action first.");
            busy = true;
            editorPage.IsEnabled = pausePage.IsEnabled = false;
            try { await work(); }
            finally { busy = false; editorPage.IsEnabled = pausePage.IsEnabled = true; }
        }
        async Task ChangeAsync(object request, bool replace = false)
        {
            await RunAsync(async () =>
            {
                if (replace)
                {
                    if (HasChanges() && !await ConfirmAsync("Replace current edit?", "Unsaved changes will be lost. The source video is never changed.", "Replace")) return;
                }
                else await CommitAsync();
                var state = await CallAsync(request);
                await RefreshAsync(state, replace);
            });
        }
        undo.Click += async (_, _) => await GuardAsync(() => ChangeAsync(new { op = "undo" }));
        redo.Click += async (_, _) => await GuardAsync(() => ChangeAsync(new { op = "redo" }));

        async Task SourceMapAsync(int first)
        {
            var items = new List<MapRow>();
            if (loaded)
            {
                var info = await CallAsync(new { op = "map", offset = first });
                mapTotal = info.GetProperty("total").GetInt32();
                if (mapTotal > 0 && first >= mapTotal) { await SourceMapAsync(0); return; }
                foreach (var row in info.GetProperty("rows").EnumerateArray())
                    items.Add(new MapRow(row.GetProperty("ms").GetInt64(), row.GetProperty("action").ToString(),
                        row.GetProperty("from").ToString(), row.GetProperty("to").ToString(),
                        row.GetProperty("start").ToString(), row.GetProperty("end").ToString()));
            }
            else mapTotal = 0;
            mapOffset = first;
            map.ItemsSource = items;
            mapBody.Visibility = ShowIf(loaded);
            emptyMap.Visibility = ShowIf(!loaded);
            mapPages.Visibility = ShowIf(mapTotal > pageSize);
            backMap.IsEnabled = first > 0;
            moreMap.IsEnabled = first + pageSize < mapTotal;
            mapInfo.Text = mapTotal > 0 ? $"{first + 1}–{first + items.Count} of {mapTotal} ranges · End times are exclusive." : "No ranges.";
            if (items.Count > 0)
            {
                map.SelectedIndex = 0;
                map.ScrollIntoView(items[0]);
            }
        }
        void DisplayTime(JsonElement info)
        {
            previewTime = info.GetProperty("position").GetInt64();
            moving = true;
            current.Value = previewTime;
            moving = false;
            var length = TimeSpan.FromMilliseconds(duration);
            clock.Text = $"Output {info.GetProperty("output")} / {(int)length.TotalHours:00}:{length:mm\\:ss\\.fff}   ·   Source {info.GetProperty("source")}";
            live.Text = info.GetProperty("caption").GetString();
        }

        async Task StillAsync(long at, string? direction = null)
        {
            if (duration < 1) throw new InvalidOperationException("Open a transcript and keep at least one range first.");
            cutScrub.Stop();
            mapClock.Stop();
            playWhenReady = false;
            cutPlayer?.Pause();
            var position = Math.Clamp(at, 0, duration - 1);
            var info = await CallAsync(new { op = direction == null ? "frame" : "join", direction, position });
            if (cutClosed) return;
            DisplayTime(info);
            preview.Visibility = Visibility.Collapsed;
            still.Source = null;
            still.Visibility = Visibility.Collapsed;
            string? bytes = info.GetProperty("image").GetString();
            screen.Visibility = ShowIf(bytes != null);
            if (bytes != null)
            {
                still.Source = await CutStillAsync(bytes);
                still.Visibility = Visibility.Visible;
            }
        }
        Task ScrubAsync(long at, string? direction = null) => RunAsync(async () =>
        {
            await CommitAsync();
            await StillAsync(at, direction);
        });
        current.ValueChanged += (_, _) =>
        {
            if (moving || cutClosed || rendering || duration < 1) return;
            mapClock.Stop();
            cutPlayer?.Pause();
            cutScrub.Stop();
            cutScrub.Start();
        };
        cutScrub.Tick += async (_, _) =>
        {
            if (busy) return;
            cutScrub.Stop();
            if (!cutClosed && !rendering && previewPage.Visibility == Visibility.Visible)
                await GuardAsync(() => ScrubAsync((long)Math.Round(current.Value)));
        };
        previewPage.RegisterPropertyChangedCallback(UIElement.VisibilityProperty, (_, _) =>
        {
            if (previewPage.Visibility == Visibility.Visible || cutClosed) return;
            playWhenReady = false;
            cutPlayer?.Pause();
            mapClock.Stop();
            cutScrub.Stop();
        });
        mapClock.Tick += async (_, _) =>
        {
            if (checkingClock || cutClosed || cutPlayer == null || cutSource == null || busy || rendering || duration == 0) return;
            var position = Math.Clamp((long)cutPlayer.PlaybackSession.Position.TotalMilliseconds, 0, duration - 1);
            var source = cutSource;
            checkingClock = true;
            try
            {
                await GuardAsync(async () =>
                {
                    var info = await CallAsync(new { op = "clock", position });
                    if (!mapClock.IsEnabled || source != cutSource || cutClosed || busy) return;
                    DisplayTime(info);
                });
            }
            finally { checkingClock = false; }
        };

        async Task PreviewAsync(long at, bool play = false)
        {
            await RunAsync(async () =>
            {
                await CommitAsync();
                if (duration < 1) throw new InvalidOperationException("Open a transcript and keep at least one range first.");
                GoTo(2);
                previewTime = Math.Clamp(at, 0, duration - 1);
                if (!play || !attached)
                {
                    await StillAsync(previewTime);
                    if (play) Notify("Attach the matching video for playback. You can still step through caption times.");
                    return;
                }
                cutScrub.Stop();
                screen.Visibility = preview.Visibility = Visibility.Visible;
                still.Visibility = Visibility.Collapsed;
                if (cutSource != null && cutPlayer?.PlaybackSession.CanSeek == true)
                {
                    cutPlayer.PlaybackSession.Position = TimeSpan.FromMilliseconds(previewTime);
                    cutPlayer.Play();
                    mapClock.Start();
                    return;
                }
                clock.Text = "Preparing the edited video…";
                try
                {
                    var plan = await CallAsync(new { op = "preview" });
                    var file = await StorageFile.GetFileFromPathAsync(plan.GetProperty("path").GetString());
                    var source = await MediaClip.CreateFromFileAsync(file);
                    var edited = new MediaComposition();
                    foreach (var part in plan.GetProperty("spans").EnumerateArray())
                    {
                        var clip = source.Clone();
                        clip.TrimTimeFromStart = TimeSpan.FromMilliseconds(part.GetProperty("source_in_ms").GetInt64());
                        var tail = source.OriginalDuration - TimeSpan.FromMilliseconds(part.GetProperty("source_out_ms").GetInt64());
                        clip.TrimTimeFromEnd = tail > TimeSpan.Zero ? tail : TimeSpan.Zero;
                        edited.Clips.Add(clip);
                    }
                    var stream = edited.GeneratePreviewMediaStreamSource(plan.GetProperty("width").GetInt32(), plan.GetProperty("height").GetInt32());
                    ReleasePreview();
                    composition = edited;
                    duration = plan.GetProperty("duration").GetInt64();
                    playWhenReady = previewPage.Visibility == Visibility.Visible;
                    if (cutPlayer == null)
                    {
                        cutPlayer = new MediaPlayer { AutoPlay = false };
                        preview.SetMediaPlayer(cutPlayer);
                        cutPlayer.MediaOpened += (_, _) => DispatcherQueue.TryEnqueue(() =>
                        {
                            if (cutClosed || cutSource == null || !playWhenReady) return;
                            playWhenReady = false;
                            if (cutPlayer.PlaybackSession.CanSeek)
                                cutPlayer.PlaybackSession.Position = TimeSpan.FromMilliseconds(previewTime);
                            cutPlayer.Play();
                            mapClock.Start();
                        });
                        cutPlayer.MediaFailed += (_, _) => DispatcherQueue.TryEnqueue(async () =>
                        {
                            if (cutClosed || cutSource == null) return;
                            ReleasePreview();
                            playbackHint.Text = "Playback unavailable. Scrub decoded stills or retry Play.";
                            if (!busy && !rendering && previewPage.Visibility == Visibility.Visible)
                                await GuardAsync(() => ScrubAsync(previewTime));
                        });
                    }
                    cutSource = MediaSource.CreateFromMediaStreamSource(stream);
                    cutPlayer.Source = cutSource;
                }
                catch (Exception ex)
                {
                    ReleasePreview();
                    playbackHint.Text = $"Playback unavailable. Scrub decoded stills or retry Play. {ex.Message}";
                    await StillAsync(previewTime);
                }
            });
        }
        Task TogglePlayAsync()
        {
            if (cutPlayer?.PlaybackSession.PlaybackState == MediaPlaybackState.Playing)
            {
                cutPlayer.Pause();
                return Task.CompletedTask;
            }
            return PreviewAsync(previewTime + 100 >= duration ? 0 : previewTime, true);
        }

        string[] movies = [".mp4", ".mov", ".m4v", ".wmv", ".mkv", ".avi", ".webm"];
        string[] documents = [".srt", ".vtt", ".json"];
        Task IntakeAsync(string[] paths) => RunAsync(async () =>
        {
            var plan = await CallAsync(new { op = "review_input", paths });
            string? video = plan.GetProperty("video").GetString();
            if (plan.GetProperty("document").GetString() is string document)
            {
                if (HasChanges() && !await ConfirmAsync("Replace current edit?", "Unsaved captions, cuts and pause settings will be lost.", "Replace")) return;
                await RefreshAsync(await CallAsync(new { op = "open", path = document, video, confirmed = true }), true);
            }
            else await RefreshAsync(await CallAsync(new { op = "attach", path = video }), preserveDraft: true);
            GoTo(0);
        });
        ReceivePathsAsync = IntakeAsync;
        async Task AttachAsync()
        {
            if (!busy && !rendering && await OpenFileAsync(movies) is string path)
                await IntakeAsync([path]);
        }
        async Task OpenAsync()
        {
            if (!busy && !rendering && await OpenFileAsync(documents) is string path)
                await IntakeAsync([path]);
        }
        var attach = ActionButton("Attach video", AttachAsync);
        var open = ActionButton("Open", OpenAsync, true);
        AddAccelerator(VirtualKey.O, VirtualKeyModifiers.Control, async () => { GoTo(0); await GuardAsync(OpenAsync); });
        AddAccelerator(VirtualKey.M, VirtualKeyModifiers.Control, async () => { GoTo(0); await GuardAsync(AttachAsync); });
        AddAccelerator(VirtualKey.F, VirtualKeyModifiers.Control, () => { GoTo(0); search.Focus(FocusState.Keyboard); });
        AddAccelerator(VirtualKey.S, VirtualKeyModifiers.Control, () =>
        {
            GoTo(3);
            format.SelectedIndex = 0;
            fileName.Focus(FocusState.Keyboard);
        });
        Root.AllowDrop = true;
        Root.DragOver += (_, args) =>
        {
            if (!busy && !rendering && args.DataView.Contains(StandardDataFormats.StorageItems))
                args.AcceptedOperation = DataPackageOperation.Copy;
        };
        Root.Drop += async (_, args) =>
        {
            if (busy || rendering || !args.DataView.Contains(StandardDataFormats.StorageItems)) return;
            await GuardAsync(async () =>
            {
                IReadOnlyList<IStorageItem> items;
                var deferral = args.GetDeferral();
                try { items = await args.DataView.GetStorageItemsAsync(); }
                finally { deferral.Complete(); }
                await IntakeAsync(items.Select(item => item.Path).ToArray());
            });
        };
        void Shortcut(VirtualKey key, VirtualKeyModifiers modifiers, Func<Task> action)
        {
            var shortcut = new KeyboardAccelerator { Key = key, Modifiers = modifiers };
            shortcut.Invoked += async (_, args) =>
            {
                if (busy || rendering || cutClosed || !loaded || hostDialog ||
                    FocusManager.GetFocusedElement(Root.XamlRoot) is TextBox or NumberBox ||
                    (modifiers == VirtualKeyModifiers.None && previewPage.Visibility != Visibility.Visible)) return;
                args.Handled = true;
                await GuardAsync(action);
            };
            Root.KeyboardAccelerators.Add(shortcut);
        }
        Shortcut(VirtualKey.Z, VirtualKeyModifiers.Control, () => ChangeAsync(new { op = "undo" }));
        Shortcut(VirtualKey.Y, VirtualKeyModifiers.Control, () => ChangeAsync(new { op = "redo" }));
        Shortcut(VirtualKey.Space, VirtualKeyModifiers.None, TogglePlayAsync);
        Task StepAsync(int direction) => ScrubAsync(previewTime + direction * (long)Math.Round(frameMs));
        Shortcut(VirtualKey.Left, VirtualKeyModifiers.None, () => StepAsync(-1));
        Shortcut(VirtualKey.Right, VirtualKeyModifiers.None, () => StepAsync(1));
        search.KeyDown += async (_, args) =>
        {
            if (args.Key != VirtualKey.Enter) return;
            args.Handled = true;
            await GuardAsync(() => RunAsync(() => SearchAsync(0)));
        };
        cutOnly.Click += async (_, _) => await GuardAsync(() => RunAsync(() => SearchAsync(0)));
        backParts.Click += async (_, _) => await GuardAsync(() => RunAsync(() => SearchAsync(Math.Max(0, offset - pageSize))));
        moreParts.Click += async (_, _) => await GuardAsync(() => RunAsync(() => SearchAsync(offset + pageSize)));
        toggleSentence.Click += async (_, _) => await GuardAsync(() => ChangeAsync(new { op = "toggle", index = Part().Index, sentence = true }));
        togglePart.Click += async (_, _) => await GuardAsync(() => ChangeAsync(new { op = "toggle", index = Part().Index, sentence = false }));
        ToolTipService.SetToolTip(undo, "Undo (Ctrl+Z)");
        ToolTipService.SetToolTip(redo, "Redo (Ctrl+Y)");
        var filter = WithActions(search, RustyUi.Toolbar(cutOnly, ActionButton("Find", () => RunAsync(() => SearchAsync(0)))));
        var parts = Card(CutPanel(filter, WithActions(range, transcriptPages), partTable));
        selection.Children.Add(Card(CutPanel(details, partTiming,
            RustyUi.Toolbar(toggleSentence, togglePart, ActionButton("Preview from here", () => PreviewAsync(Part().Output))),
            RustyUi.Inset(CutPanel(Caption("Original"), new ScrollViewer { Content = original, MaxHeight = 112 })),
            wording, protect, partHint,
            RustyUi.Toolbar(ActionButton("Apply", () => RunAsync(CommitAsync)),
                ActionButton("Reset", () => { Select(selected); return Task.CompletedTask; }),
                ActionButton("Original text", () => { wording.Text = Part().Original; Draft(); return Task.CompletedTask; })))));
        var inspector = new Grid { Children = { selection, emptySelection, noMatches } };
        var doc = CutPanel(WithActions(heading, RustyUi.Toolbar(unsaved, undo, redo)), totals, videoInfo);
        doc.Spacing = 4;
        transcriptBody.Children.Add(CutPanel(doc, RustyUi.Pair(parts, inspector, 755, 1.36)));
        editorPage.Content = new Grid { Children = { CutPanel(intro, attachedInfo), transcriptBody } };
        editorPage.SizeChanged += (_, e) =>
            transcript.MaxHeight = Math.Clamp(e.NewSize.Height - 252, 204, e.NewSize.Width < 755 ? 342 : 720);
        AddPage("Transcript", "\uE8BD", editorPage, commands: RustyUi.Toolbar(
            ActionButton("New", () => ChangeAsync(new { op = "new", confirmed = true }, true)), attach, open));

        backMap.Click += async (_, _) => await GuardAsync(() => SourceMapAsync(Math.Max(0, mapOffset - pageSize)));
        moreMap.Click += async (_, _) => await GuardAsync(() => SourceMapAsync(mapOffset + pageSize));
        var gapSettings = Card(CutPanel(headline, shorten,
            RustyUi.Pair(threshold, retain, 292), CutHint("Keep less than the threshold. Intro and outro stay intact."),
            ActionButton("Apply gap settings", async () =>
            {
                mapOffset = 0;
                if (pending || pendingPauses) await RunAsync(CommitAsync);
                else await SourceMapAsync(0);
            }, true),
            RustyUi.Inset(CutHint("Gaps are time between captions, not detected silence. They may contain speech or music. Protect individual gaps in the transcript."))));
        gapSettings.VerticalAlignment = VerticalAlignment.Top;
        var joins = Card(CutPanel(WithActions(mapInfo, mapPages), CutTable(SourceInterval(null), map),
            ActionButton("Preview this join", () => PreviewAsync((map.SelectedItem as MapRow)?.Position ?? throw new InvalidOperationException("Select a range.")))));
        mapBody.Children.Add(CutPanel(
            Card(CutPanel(Heading("Original timeline"), ribbon, RustyUi.Toolbar(
                RangeKey('K', "Kept"), RangeKey('C', "Cut"), RangeKey('P', "Shortened gap")))),
            RustyUi.Pair(joins, gapSettings, 740, 1.28)));
        pausePage.Content = new Grid { Children = { emptyMap, mapBody } };
        pausePage.SizeChanged += (_, e) =>
            map.MaxHeight = Math.Clamp(e.NewSize.Height - 284, 204, e.NewSize.Width < 740 ? 342 : 720);
        AddPage("Pauses & source map", "\uE9D9", pausePage, () => SourceMapAsync(0));
        map.DoubleTapped += async (_, _) =>
        {
            if (map.SelectedItem is MapRow row) await GuardAsync(() => PreviewAsync(row.Position));
        };
        map.KeyDown += async (_, args) =>
        {
            if (args.Key == VirtualKey.Enter && map.SelectedItem is MapRow row)
            {
                args.Handled = true;
                await GuardAsync(() => PreviewAsync(row.Position));
            }
        };
        preview.Visibility = Visibility.Collapsed;
        previewPage.SizeChanged += (_, e) =>
            screen.Height = Math.Clamp(Math.Min((e.NewSize.Width - 34) * 9 / 16, e.NewSize.Height - 240), 192, 680);
        previewBody.Children.Add(Card(CutPanel(screen, captionLine, clock, current,
            RustyUi.Toolbar(ActionButton("Play / pause", TogglePlayAsync, true),
                ActionButton("Previous frame", () => StepAsync(-1)), ActionButton("Next frame", () => StepAsync(1)),
                ActionButton("Previous join", () => ScrubAsync(previewTime, "previous")),
                ActionButton("Next join", () => ScrubAsync(previewTime, "next")),
                ActionButton("Retry still", () => ScrubAsync(previewTime))), playbackHint)));
        previewPage.Content = new Grid { Children = { noPreview, previewBody } };
        fromPart.Children.Add(ActionButton("From part", () => PreviewAsync(Part().Output)));
        previewActions.Children.Add(RustyUi.Toolbar(ActionButton("From start", () => PreviewAsync(0)), fromPart));
        AddPage("Preview", "\uE714", previewPage, async () =>
        {
            if (busy || rendering || duration < 1) return;
            if (pending || pendingPauses) { Notify("Apply your caption and pause settings first."); return; }
            await ScrubAsync(previewTime);
        }, previewActions);

        var showFolder = ActionButton("Show saved files", async () =>
        {
            if (savedFolder == null) return;
            var folder = await StorageFolder.GetFolderFromPathAsync(savedFolder);
            var options = new FolderLauncherOptions();
            if (savedFile != null) options.ItemsToSelect.Add(await StorageFile.GetFileFromPathAsync(savedFile));
            if (!await Launcher.LaunchFolderAsync(folder, options)) Notify("Could not open the export folder.", InfoBarSeverity.Warning);
        });
        showFolder.Visibility = Visibility.Collapsed;
        var cancel = ActionButton("Cancel render", async () =>
        {
            receipt.Text = "Stopping the render…";
            await CallAsync(new { op = "cancel" });
        });
        cancel.Visibility = Visibility.Collapsed;
        var render = ActionButton("Render MP4 bundle", async () =>
        {
            if (busy || rendering) return;
            await RunAsync(CommitAsync);
            if (renderBlock != null) throw new InvalidOperationException(renderBlock);
            if (await OpenFolderAsync() is not string folder) return;
            if (!await ConfirmAsync("Render edited video?", $"Create a numbered folder in {folder} with an MP4, two subtitle tracks and a project containing the removed wording.", "Render")) return;
            ReleasePreview();
            rendering = true;
            editorPage.IsEnabled = pausePage.IsEnabled = exportSettings.IsEnabled = false;
            showFolder.Visibility = Visibility.Collapsed;
            delivery.Visibility = progress.Visibility = cancel.Visibility = Visibility.Visible;
            progress.Value = 0;
            receipt.Text = "Preparing render…";
            try
            {
                await CallAsync(new { op = "render", folder, confirmed = true });
                while (!cutClosed)
                {
                    await Task.Delay(250);
                    if (cutClosed) return;
                    var result = await CallAsync(new { op = "progress" });
                    if (!result.GetProperty("done").GetBoolean())
                    {
                        progress.Value = result.GetProperty("percent").GetDouble();
                        receipt.Text = $"Rendering · {progress.Value:0}%";
                        continue;
                    }
                    if (result.GetProperty("cancelled").GetBoolean()) receipt.Text = "Render cancelled.";
                    else
                    {
                        receipt.Text = $"Saved {result.GetProperty("path")}";
                        savedFolder = result.GetProperty("path").GetString();
                        savedFile = null;
                        showFolder.Visibility = Visibility.Visible;
                        await RefreshAsync(result.GetProperty("state"));
                        Notify("Bundle saved. The project includes removed text.", InfoBarSeverity.Success);
                    }
                    return;
                }
            }
            catch (Exception ex) { receipt.Text = ex.Message; throw; }
            finally
            {
                rendering = false;
                progress.Visibility = cancel.Visibility = Visibility.Collapsed;
                showFolder.Visibility = ShowIf(savedFolder != null);
                editorPage.IsEnabled = pausePage.IsEnabled = exportSettings.IsEnabled = true;
            }
        }, true);
        var save = ActionButton("Save a new copy", async () =>
        {
            if (busy || rendering) return;
            if (await OpenFolderAsync() is not string folder) return;
            await RunAsync(async () =>
            {
                await CommitAsync();
                var choice = new[] { "project", "srt", "vtt" }[format.SelectedIndex];
                var result = await CallAsync(new { op = "save", folder, name = fileName.Text, format = choice });
                await RefreshAsync(result.GetProperty("state"), invalidate: false);
                receipt.Text = $"Saved {result.GetProperty("path")}";
                savedFolder = folder;
                savedFile = result.GetProperty("path").GetString();
                delivery.Visibility = showFolder.Visibility = Visibility.Visible;
            });
        });
        var copyNote = CutHint("The project preserves every cut and original word. Do not share it with a redacted video.");
        format.SelectionChanged += (_, _) => copyNote.Text = format.SelectedIndex == 0
            ? "The project preserves every cut and original word. Do not share it with a redacted video."
            : "Retimed subtitles include only the captions kept in this edit. Save a project separately to preserve your cuts.";
        var copy = Card(CutPanel(Heading("Project or subtitles"), format, fileName, copyNote, save));
        renderTools.Children.Add(render);
        attachForRender.Children.Add(ActionButton("Attach video", AttachAsync));
        var videoBundle = Card(CutPanel(Heading("Video bundle"), renderInfo,
            CutHint("Create a numbered folder with an MP4, retimed SRT and WebVTT tracks, and the reversible project. Captions are not burned in."),
            RustyUi.Inset(CutHint("The project includes removed wording. Keep it private when sharing the video.")),
            new Grid { Children = { renderTools, attachForRender } }));
        exportOptions.Children.Add(CutPanel(RustyUi.Inset(exportInfo), RustyUi.Pair(copy, videoBundle, 692)));
        delivery.Children.Add(Card(CutPanel(new ScrollViewer { Content = receipt, MaxHeight = 88 },
            progress, RustyUi.Toolbar(cancel, showFolder))));
        delivery.Margin = new Thickness(0, 0, 0, 12);
        var exportPage = new Grid { Children = { delivery, exportSettings } };
        exportPage.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        exportPage.RowDefinitions.Add(new RowDefinition());
        Grid.SetRow(exportSettings, 1);
        AddPage("Export", "\uE74E", exportPage);
    }
}
