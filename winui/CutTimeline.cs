using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Storage.Streams;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private static async Task<BitmapImage> CutStillAsync(string jpeg)
    {
        using var stream = new InMemoryRandomAccessStream();
        using var writer = new DataWriter(stream);
        writer.WriteBytes(Convert.FromBase64String(jpeg));
        await writer.StoreAsync();
        writer.DetachStream();
        stream.Seek(0);
        var bitmap = new BitmapImage();
        await bitmap.SetSourceAsync(stream);
        return bitmap;
    }

    private static SolidColorBrush RangeBrush(char kind) => new(kind switch
    {
        'C' => Microsoft.UI.Colors.IndianRed,
        'P' => Microsoft.UI.Colors.Goldenrod,
        _ => Microsoft.UI.Colors.Teal
    });

    private static Grid RangeKey(char kind, string label)
    {
        var swatch = new Border
        {
            Background = RangeBrush(kind), Height = 10, Width = 10, CornerRadius = new CornerRadius(3),
            VerticalAlignment = VerticalAlignment.Center
        };
        var key = RustyUi.Cells((swatch, 1), (CutHint(label), 1));
        key.ColumnDefinitions[0].Width = GridLength.Auto;
        key.ColumnSpacing = 6;
        return key;
    }

    private static Grid SourceInterval(MapRow? row)
    {
        static TextBlock Times(string start, string end)
        {
            var text = RustyUi.Cell($"{start}\n{end}", numeric: true);
            text.TextWrapping = TextWrapping.Wrap;
            return text;
        }
        if (row == null)
            return RustyUi.Cells((RustyUi.Cell("Edit", muted: true), 1),
                (RustyUi.Cell("Source", true, true), 1.35), (RustyUi.Cell("Output", true, true), 1.35));
        return RustyUi.Cells((RangeKey(row.Action[0], row.Action == "Pause" ? "Shorten" : row.Action), 1),
            (Times(row.From, row.To), 1.35), (Times(row.Start, row.End), 1.35));
    }

    private static void ShowSourceRanges(Grid ribbon, string overview)
    {
        ribbon.Children.Clear();
        ribbon.ColumnDefinitions.Clear();
        for (int i = 0; i < overview.Length;)
        {
            int first = i;
            while (i < overview.Length && overview[i] == overview[first]) ++i;
            var segment = new Border { Background = RangeBrush(overview[first]) };
            Grid.SetColumn(segment, ribbon.ColumnDefinitions.Count);
            ribbon.ColumnDefinitions.Add(new ColumnDefinition { Width = new(i - first, GridUnitType.Star) });
            ribbon.Children.Add(segment);
        }
    }
}
