public import SwiftUI

public enum Theme {
    public enum Background {
        public static let primary = token("BackgroundPrimary")
        public static let secondary = token("BackgroundSecondary")
        public static let elevated = token("BackgroundElevated")
        public static let sidebar = token("BackgroundSidebar")
    }

    public enum Text {
        public static let primary = token("TextPrimary")
        public static let secondary = token("TextSecondary")
        public static let tertiary = token("TextTertiary")
        public static let disabled = token("TextDisabled")
        public static let onAccent = token("TextOnAccent")
    }

    public enum Status {
        public static let success = token("StatusSuccess")
        public static let processing = token("StatusProcessing")
        public static let warning = token("StatusWarning")
        public static let error = token("StatusError")
        public static let inactive = token("StatusInactive")
    }

    public enum Stage {
        public static let top = token("StageTop")
        public static let bottom = token("StageBottom")
        public static let plane = token("StagePlane")
        public static let tile = token("StageTile")
        public static let bar = token("StageBar")
    }

    public enum Inverse {
        public static let surface = token("InverseSurface")
        public static let primary = token("InversePrimary")
        public static let secondary = token("InverseSecondary")
        public static let accent = token("InverseAccent")
    }

    public static let accent = token("Accent")
    public static let accentFill = token("AccentFill")
    public static let accentGlass = token("AccentGlass")
    public static let errorFill = token("ErrorFill")
    public static let data = token("DataSeries")
    public static let selection = token("Selection")
    public static let fillMuted = token("FillMuted")
    public static let hover = token("Hover")
    public static let pressed = token("Pressed")
    public static let focus = token("Focus")
    public static let separator = token("Separator")
    public static let control = token("Control")

    public enum Radius {
        public static let card: CGFloat = 16
        public static let floating: CGFloat = 12
        public static let badge: CGFloat = 9
        public static let control: CGFloat = 8
        public static let segment: CGFloat = 6
    }

    public nonisolated enum Spacing {
        public static let page: CGFloat = 20
        public static let card: CGFloat = 16
        public static let gap: CGFloat = 12
    }

    private static func token(_ name: String) -> Color { Color(name, bundle: .module) }
}

extension Font {
    public static func display(_ size: CGFloat) -> Font { .system(size: size, weight: .medium).width(.expanded) }
}
