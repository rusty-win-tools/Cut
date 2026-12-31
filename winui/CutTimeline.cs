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

    private static void ShowSourceRanges(Grid ribbon, string overview)
    {
        ribbon.Children.Clear();
        ribbon.ColumnDefinitions.Clear();
        for (int i = 0; i < overview.Length;)
        {
            int first = i;
            while (i < overview.Length && overview[i] == overview[first]) ++i;
            var color = overview[first] switch
            {
                'C' => Microsoft.UI.Colors.IndianRed,
                'P' => Microsoft.UI.Colors.Goldenrod,
                _ => Microsoft.UI.Colors.Teal
            };
            var segment = new Border { Background = new SolidColorBrush(color) };
            Grid.SetColumn(segment, ribbon.ColumnDefinitions.Count);
            ribbon.ColumnDefinitions.Add(new ColumnDefinition { Width = new(i - first, GridUnitType.Star) });
            ribbon.Children.Add(segment);
        }
    }
}
