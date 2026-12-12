using System;
using System.Windows;
using System.Windows.Media;

namespace DesktopBar.UI
{
    // 一张冻结的矢量画，切换主题时才生成。预览不采集用户桌面，也不启动玻璃捕获。
    internal static class OverviewLandscape
    {
        internal static DrawingBrush Create(bool light)
        {
            var image = new DrawingGroup();
            using (var d = image.Open())
            {
                Brush Ink(string day, string night) => Ui.Brush(light ? day : night);
                void Layer(string day, string night, string path)
                    => d.DrawGeometry(Ink(day, night), null, Geometry.Parse(path));
                var sky = new LinearGradientBrush
                {
                    StartPoint = new Point(.5, 0), EndPoint = new Point(.5, 1),
                    GradientStops = new GradientStopCollection
                    {
                        new(Ui.ParseColor(light ? "#EAA482" : "#242339"), 0),
                        new(Ui.ParseColor(light ? "#FFDBAA" : "#695677"), .56),
                        new(Ui.ParseColor(light ? "#F5B781" : "#DB8E7F"), 1)
                    }
                };
                d.DrawRectangle(sky, null, new Rect(0, 0, 744, 158));
                var random = new Random(42);
                if (!light)
                    for (int i = 0; i < 67; i++)
                    {
                        double radius = .35 + random.NextDouble() * .55;
                        d.DrawEllipse(Ui.Brush("#FFEDDD", random.NextDouble() * .65 + .2), null,
                            new Point(random.Next(20, 733), random.Next(1, 85)), radius, radius);
                    }

                var sun = new Point(514, 84);
                d.DrawEllipse(Ui.Brush("#FFF5DA", .09), null, sun, 44, 44);
                d.DrawEllipse(Ui.Brush("#FFF5DA", .13), null, sun, 33, 33);
                d.DrawEllipse(Ink("#FFFADE", "#FFF0DD"), null, sun, 23, 23);
                Layer("#EBAD89", "#79627D", "M0,72 L65,51 112,63 175,49 218,65 238,63 313,86 345,81 386,94 439,76 475,90 505,85 553,89 614,59 657,70 744,37 V158 H0 Z");
                Layer("#D98768", "#514368", "M0,38 L46,56 76,52 127,73 160,67 209,84 235,77 289,94 325,86 396,108 430,99 459,101 495,94 527,100 582,81 612,88 696,58 744,49 V158 H0 Z");
                Layer("#B96956", "#373752", "M0,56 Q76,73 120,88 T214,94 L253,91 Q339,112 399,112 H534 Q617,94 674,81 L718,78 744,64 V158 H0 Z");
                Layer("#F9C58E", "#A77883", "M383,111 H639 L579,134 632,158 H310 L399,134 362,122 438,116 Z");
                Layer("#E69970", "#755A73", "M374,118 H615 L569,131 634,158 H325 L388,136 364,124 450,122 Z");
                Layer("#FBE0A7", "#D79890", "M481,112 H535 L496,114 Z M482,119 H540 L503,120 Z M449,125 H517 L477,126 Z M492,130 H563 L517,131 Z M435,138 H502 L480,140 Z");
                Layer("#894943", "#27283D", "M0,63 C83,54 155,94 235,103 S349,116 421,129 L354,132 456,158 H0 Z");
                Layer("#8C5047", "#28293D", "M744,69 Q678,79 640,104 L575,120 641,123 554,136 572,158 H744 Z");
                Layer("#613939", "#1D1E30", "M0,81 C94,81 120,101 196,113 S285,121 337,140 L415,158 H0 Z");
                Layer("#543238", "#181927", "M744,86 Q702,98 674,116 L603,141 552,147 503,158 H744 Z");

                var tree = Geometry.Parse("M0,0 L-2.5,8 -1.5,7 -4,13 -2,12 -5,18 -1,17 -1,20 1,20 1,17 5,18 2,12 4,13 1.5,7 2.5,8 Z");
                var pine = Ink("#543238", "#181927");
                for (int i = 0; i < 66; i++)
                {
                    double x = 572 + random.NextDouble() * 171;
                    double y = 149 - (x - 572) * .31 + random.NextDouble() * 7;
                    double scale = (.35 + random.NextDouble() * 1.9) * (x - 540) / 204;
                    d.PushTransform(new TranslateTransform(x, y - scale * 19));
                    d.PushTransform(new ScaleTransform(scale * .8, scale));
                    d.DrawGeometry(pine, null, tree);
                    d.Pop();
                    d.Pop();
                }
                var shade = new LinearGradientBrush(Color.FromArgb(83, 26, 14, 24), Colors.Transparent, 0);
                d.DrawRectangle(shade, null, new Rect(0, 0, 435, 158));
                d.DrawGeometry(null, new Pen(Ink("#854F46", "#E4B7AD"), 1.2),
                    Geometry.Parse("M365,59 Q370,58 374,63 Q377,57 382,56 M387,69 Q391,69 394,72 Q396,68 400,68 M346,69 Q350,69 352,72 Q354,68 358,67"));
            }
            var brush = new DrawingBrush(image)
            {
                ViewboxUnits = BrushMappingMode.Absolute, Viewbox = new Rect(0, 0, 744, 158), Stretch = Stretch.Fill
            };
            brush.Freeze();
            return brush;
        }
    }
}
