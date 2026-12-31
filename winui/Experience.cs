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

    private sealed record MapRow(long Position, string Display);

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

    private static StackPanel CutBar(params UIElement[] elements)
    {
        var panel = CutPanel(elements);
        panel.Orientation = Orientation.Horizontal;
        panel.Spacing = 8;
        return panel;
    }

    private static ListView CutList(string label, string display)
    {
        var list = new ListView { DisplayMemberPath = display, Height = 298, SelectionMode = ListViewSelectionMode.Single };
        AutomationProperties.SetName(list, label);
        return list;
    }

    private static TextBlock CutHint(string message)
    {
        var hint = Caption(message);
        hint.TextWrapping = TextWrapping.Wrap;
        return hint;
    }

    private void BuildPages()
    {
        var heading = Heading("Open a transcript or Cut project");
        heading.TextTrimming = TextTrimming.CharacterEllipsis;
        var videoInfo = CutHint("Choose captions or video first. Projects never open media automatically.");
        var totals = CutHint("Load an SRT or VTT to edit video through text.");
        var search = new TextBox { PlaceholderText = "Find original or edited words", Width = 218, MaxLength = 256 };
        AutomationProperties.SetName(search, "Search transcript");
        var cutOnly = new CheckBox { Content = "Cut only" };
        var transcript = CutList("Transcript parts", nameof(PartRow.Display));
        var range = Caption("");
        var details = Heading("Select a part");
        var original = new TextBlock { IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap };
        var wording = new TextBox { Header = "Corrected caption", MaxLength = 4096, TextWrapping = TextWrapping.Wrap };
        var protect = new CheckBox { Content = "Keep the gap before this part" };
        var partHint = CutHint("Caption corrections do not change the recorded speech.");
        var headline = Heading("Pause edits");
        var shorten = new CheckBox { Content = "Shorten long inter-caption gaps" };
        var threshold = new NumberBox { Header = "Threshold (ms)", Minimum = 500, Maximum = 30000, Value = 1500, SmallChange = 100, Width = 178, SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact };
        var retain = new NumberBox { Header = "Retain (ms)", Minimum = 0, Maximum = 29999, Value = 300, SmallChange = 50, Width = 178, SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact };
        var map = CutList("Source to output timeline", nameof(MapRow.Display));
        var ribbon = new Grid { Height = 14 };
        AutomationProperties.SetName(ribbon, "Original timeline: teal kept, red cut, gold shortened gap");
        var mapInfo = Caption("");
        var preview = new MediaPlayerElement { AutoPlay = false, AreTransportControlsEnabled = true, Height = 338 };
        AutomationProperties.SetName(preview, "Edited composition preview");
        var still = new Image { Height = 338, Visibility = Visibility.Collapsed };
        AutomationProperties.SetName(still, "Decoded source frame at the edited playhead");
        var clock = CutHint("Open captions to review the edited timeline.");
        var current = new Slider { Minimum = 0, Maximum = 1, IsEnabled = false, StepFrequency = 1, IsThumbToolTipEnabled = false };
        AutomationProperties.SetName(current, "Edited playhead in milliseconds");
        var previewPage = new ScrollViewer();
        var playbackHint = CutHint("Preview the captions alone, or attach a video for picture and sound.");
        var live = new TextBlock { FontSize = 20, TextWrapping = TextWrapping.Wrap, TextAlignment = TextAlignment.Center };
        var exportInfo = CutHint("No transcript loaded.");
        var fileName = new TextBox { Header = "New filename, without extension", Text = "Edited", MaxLength = 160 };
        var format = new ComboBox { Header = "Output", ItemsSource = new[] { "Project · .cut.json", "Retimed SubRip · .srt", "Retimed WebVTT · .vtt" }, SelectedIndex = 0 };
        var receipt = new TextBlock { TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
        var progress = new ProgressBar { Visibility = Visibility.Collapsed, Maximum = 100 };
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
        CanClosePreviewAsync = async () =>
        {
            if (busy || rendering) { Notify("Wait for the active command or cancel the render."); return false; }
            return !HasChanges() || await ConfirmAsync("Discard changes?", "Unsaved cuts, captions and pause settings will be lost.", "Discard");
        };

        void Draft()
        {
            if (updating || selected == null) return;
            pending = wording.Text != selected.Text || protect.IsChecked != selected.Protected;
            partHint.Text = pending ? "Unapplied changes · Apply or reset this part before switching." : "Caption corrections do not change recorded speech.";
        }
        wording.TextChanging += (_, _) => Draft();
        protect.Click += (_, _) => Draft();
        shorten.Click += (_, _) => pendingPauses = true;
        foreach (var number in new[] { threshold, retain })
            number.ValueChanged += (_, _) => { if (!updating) pendingPauses = true; };

        void Select(PartRow? row)
        {
            updating = true;
            selected = row;
            transcript.SelectedItem = row;
            details.Text = row == null ? "Select a part" : $"Sentence {row.Sentence} · Part {row.Index + 1}";
            original.Text = row == null ? "" : $"{row.Time} → {row.End}{(row.Estimated ? " · estimated" : "")}\nOutput: {(row.Removed ? "cut" : row.OutputTime)}\n{row.Original}";
            wording.Text = row?.Text ?? "";
            protect.IsChecked = row?.Protected ?? false;
            protect.Content = row?.Gap > 0 ? $"Keep preceding {row.Gap:N0} ms gap" : "No preceding gap";
            protect.IsEnabled = row?.Gap > 0;
            wording.IsEnabled = row != null;
            partHint.Text = row?.Removed == true ? "Cut from output · Restore this part or its sentence to bring it back." :
                "Caption corrections do not change recorded speech.";
            pending = updating = false;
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
            range.Text = matches == 0 ? (loaded ? "No matching parts." : "Open an SRT, VTT or .cut.json file.") : $"{offset + 1}–{offset + rows.Count} of {matches} parts · ~ estimated boundary";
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
                still.Visibility = preview.Visibility = Visibility.Collapsed;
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
            playbackHint.Text = attached ? "Step through decoded stills or play the edited video. Frame steps use the nominal frame rate."
                : "Caption preview only. Attach a video for picture and sound.";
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
            heading.Text = loaded ? $"{state.GetProperty("title")}{(dirty ? " • Unsaved" : "")}" : "Open a transcript or Cut project";
            totals.Text = loaded ? $"{state.GetProperty("parts")} parts   ·   {state.GetProperty("cuts")} cut   ·   {state.GetProperty("gaps")} gaps shortened   ·   {state.GetProperty("original")} → {state.GetProperty("edited")}" : "Load an SRT or VTT to edit video through text.";
            exportInfo.Text = $"{heading.Text}\n{videoInfo.Text}\n{totals.Text}";
            renderBlock = !loaded || !attached ? "Open a transcript and attach the matching local video first."
                : duration == 0 ? "Restore a sentence to leave some footage."
                : state.GetProperty("kept").GetInt32() > 512 ? "Rendering supports up to 512 clips. Reduce cuts or shortened gaps."
                : null;
            if (loaded) exportInfo.Text += $"\n{state.GetProperty("removed")} removed · {state.GetProperty("kept")} kept clips";
            if (renderBlock != null) exportInfo.Text += $"\n{renderBlock}";
            else
            {
                var size = video.GetProperty("exportSize");
                exportInfo.Text += $"\nOutput · {size[0]} × {size[1]} · H.264 MP4";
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
                foreach (var row in info.GetProperty("rows").EnumerateArray())
                    items.Add(new MapRow(row.GetProperty("ms").GetInt64(), $"{row.GetProperty("action")}    {row.GetProperty("from")} → {row.GetProperty("to")}     ·     Output {row.GetProperty("start")} → {row.GetProperty("end")}"));
            }
            else mapTotal = 0;
            mapOffset = first;
            map.ItemsSource = items;
            mapInfo.Text = mapTotal > 0 ? $"Source → output   ·   {first + 1}–{first + items.Count} of {mapTotal} ranges" : "Open a transcript to see its source map.";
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
            if (info.GetProperty("image").GetString() is string bytes)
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
                preview.Visibility = Visibility.Visible;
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
        var parts = Card(CutPanel(heading, videoInfo, totals,
            CutBar(search, cutOnly, ActionButton("Find", () => RunAsync(() => SearchAsync(0)))),
            transcript, range,
            CutBar(ActionButton("Previous", () => RunAsync(() => SearchAsync(Math.Max(0, offset - pageSize)))),
                ActionButton("Next", () => offset + pageSize < matches ? RunAsync(() => SearchAsync(offset + pageSize)) : Task.CompletedTask), undo, redo)));
        var detail = Card(CutPanel(details, original, wording, protect,
            CutBar(ActionButton("Apply", () => RunAsync(CommitAsync)),
                ActionButton("Reset", () => { Select(selected); return Task.CompletedTask; }),
                ActionButton("Original text", () => { wording.Text = Part().Original; Draft(); return Task.CompletedTask; })),
            partHint,
            ActionButton("Cut / restore whole sentence", () => ChangeAsync(new { op = "toggle", index = Part().Index, sentence = true }), true),
            ActionButton("Cut / restore this part", () => ChangeAsync(new { op = "toggle", index = Part().Index, sentence = false })),
            ActionButton("Preview from here", () => PreviewAsync(Part().Output))));
        var panels = new Grid { RowSpacing = 12, ColumnSpacing = 12 };
        panels.ColumnDefinitions.Add(new ColumnDefinition());
        panels.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        panels.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        panels.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        Grid.SetRow(detail, 1);
        panels.Children.Add(parts);
        panels.Children.Add(detail);
        panels.SizeChanged += (_, args) =>
        {
            bool wide = args.NewSize.Width >= 812;
            Grid.SetColumn(detail, wide ? 1 : 0);
            Grid.SetRow(detail, wide ? 0 : 1);
            detail.Width = wide ? 346 : double.NaN;
        };
        editorPage.Content = panels;
        AddPage("Transcript", "\uE8BD", editorPage, commands: CutBar(
            ActionButton("New", () => ChangeAsync(new { op = "new", confirmed = true }, true)), attach, open));

        pausePage.Content = CutPanel(
            Card(CutPanel(headline, CutHint("Gaps are time between captions, not detected silence. They may include speech or music. Intro and outro stay intact."),
                shorten, CutBar(threshold, retain), ActionButton("Apply gap settings", async () =>
                {
                    await RunAsync(CommitAsync);
                    await SourceMapAsync(0);
                }, true))),
            Card(CutPanel(ribbon, CutHint("Original video · Teal kept · Red cut · Gold shortened gap. End times are exclusive."), mapInfo, map, CutBar(
                ActionButton("Previous", () => SourceMapAsync(Math.Max(0, mapOffset - pageSize))),
                ActionButton("Next", () => mapOffset + pageSize < mapTotal ? SourceMapAsync(mapOffset + pageSize) : Task.CompletedTask),
                ActionButton("Preview this join", () => PreviewAsync((map.SelectedItem as MapRow)?.Position ?? throw new InvalidOperationException("Select a range.")))))));
        AddPage("Pauses & source map", "\uE9D9", pausePage, () => SourceMapAsync(0));
        map.DoubleTapped += async (_, _) =>
        {
            if (map.SelectedItem is MapRow row) await GuardAsync(() => PreviewAsync(row.Position));
        };
        preview.Visibility = Visibility.Collapsed;
        previewPage.Content = Card(CutPanel(preview, still, live, clock, current,
            CutBar(ActionButton("Play / pause", TogglePlayAsync, true), ActionButton("Previous frame", () => StepAsync(-1)),
                ActionButton("Next frame", () => StepAsync(1))),
            CutBar(ActionButton("Previous join", () => ScrubAsync(previewTime, "previous")),
                ActionButton("Next join", () => ScrubAsync(previewTime, "next")),
                ActionButton("Retry still", () => ScrubAsync(previewTime))), playbackHint));
        AddPage("Preview", "\uE714", previewPage, async () =>
        {
            if (busy || rendering || duration < 1) return;
            if (pending || pendingPauses) { Notify("Apply your caption and pause settings first."); return; }
            await ScrubAsync(previewTime);
        }, CutBar(ActionButton("From start", () => PreviewAsync(0)), ActionButton("From part", () => PreviewAsync(Part().Output))));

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
            editorPage.IsEnabled = pausePage.IsEnabled = false;
            progress.Visibility = cancel.Visibility = Visibility.Visible;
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
                editorPage.IsEnabled = pausePage.IsEnabled = true;
            }
        }, true);
        var save = ActionButton("Save a new copy", async () =>
        {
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
                showFolder.Visibility = Visibility.Visible;
            });
        });
        AddPage("Export", "\uE74E", new ScrollViewer
        {
            Content = CutPanel(Card(CutPanel(Heading("Your edit"), exportInfo,
                    CutHint("Save the project to preserve every cut and original word. Do not share it with a redacted video."), format, fileName, save)),
                Card(CutPanel(Heading("Video and sidecars"), CutHint("Render a new H.264 MP4, retimed SRT and WebVTT and the reversible project together. Captions are not burned in."),
                    CutBar(render, cancel), progress, receipt, showFolder)))
        });
    }
}
