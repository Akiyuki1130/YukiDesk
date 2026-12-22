using System;
using System.Windows;
using Microsoft.Win32;

namespace DesktopBar.UI
{
    internal static class SettingsTheme
    {
        private static bool? _appliedLightTheme;

        internal static void Apply(int mode)
        {
            bool light = IsLight(mode);
            if (_appliedLightTheme == light) return;

            ApplyPalette(Application.Current.Resources, light);
            _appliedLightTheme = light;
        }

        internal static void ApplyTo(ResourceDictionary resources, int mode) => ApplyPalette(resources, IsLight(mode));

        internal static bool IsLight(int mode) => mode == 1 || (mode == 0 && SystemUsesLightTheme());

        private static void ApplyPalette(ResourceDictionary resources, bool light)
        {
            foreach (var (key, lightColor, darkColor) in SettingsPalette)
                resources[key] = Ui.Brush(light ? lightColor : darkColor);
        }

        private static bool SystemUsesLightTheme()
        {
            try
            {
                using var key = Registry.CurrentUser.OpenSubKey(@"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
                return Convert.ToInt32(key?.GetValue("AppsUseLightTheme", 0) ?? 0) != 0;
            }
            catch { return false; }
        }

        private static readonly (string Key, string Light, string Dark)[] SettingsPalette =
        {
            ("SettingsWindowBackground", "#FAF9F7", "#20201F"),
            ("SettingsSidebarBackground", "#F0EFEC", "#1B1B1A"),
            ("SettingsWindowBorder", "#D1CECA", "#40403E"),
            ("SettingsDivider", "#DFDCD7", "#363634"),
            ("SettingsTextBrush", "#242321", "#F0EEEA"),
            ("SettingsSubTextBrush", "#635F5A", "#B2AFAA"),
            ("SettingsLabelBrush", "#3B3936", "#DEDBD6"),
            ("SettingsHoverBackground", "#EEECE8", "#2B2B29"),
            ("SettingsControlBackground", "#FFFFFF", "#262625"),
            ("SettingsControlBorder", "#CFCCC7", "#51514E"),
            ("SettingsButtonBackground", "#EFEEEB", "#2B2B29"),
            ("SettingsButtonHover", "#E6E4DF", "#333332"),
            ("SettingsButtonPressed", "#DEDBD6", "#272726"),
            ("SettingsAccent", "#8F462F", "#F2B89B"),
            ("SettingsAccentFill", "#914A33", "#F2B89B"),
            ("SettingsAccentHover", "#7D3C27", "#F8C6AD"),
            ("SettingsAccentPressed", "#6E3220", "#E4A68A"),
            ("SettingsAccentInk", "#FFFFFF", "#211D1B"),
            ("SettingsSwitchTrack", "#DBD8D3", "#454542"),
            ("SettingsSwitchThumb", "#FFFFFF", "#F4F1ED"),
            ("SettingsSwitchThumbBorder", "#98948F", "#6C6965"),
            ("SettingsTrack", "#DFDDD9", "#444441"),
            ("SettingsNavHover", "#E8E6E2", "#282827"),
            ("SettingsNavSelected", "#E5E3DF", "#30302E"),
            ("SettingsSelected", "#F2E8E3", "#493B34"),
            ("SettingsSelectedBorder", "#C49A88", "#A97E6B"),
            ("SettingsListHover", "#EDEBE7", "#2F2F2D"),
            ("SettingsPopupBackground", "#FFFFFF", "#292928"),
            ("SettingsScrollThumb", "#9B9792", "#696762"),
            ("SettingsCloseHover", "#F4E5E1", "#432E2B"),
            ("SettingsCloseInk", "#903B31", "#FFBDB4"),
        };

    }
}
