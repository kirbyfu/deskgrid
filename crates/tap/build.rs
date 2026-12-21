//! Generates bindings for the part of the system XAML API we use; the `windows` crate has none.
//! Methods that mention a type missing from this list are left out of the bindings.

const TYPES: &[&str] = &[
    "Windows.UI.Xaml.DependencyObject",
    "Windows.UI.Xaml.ElementTheme",
    "Windows.UI.Xaml.FrameworkElement",
    "Windows.UI.Xaml.GridLength",
    "Windows.UI.Xaml.GridUnitType",
    "Windows.UI.Xaml.HorizontalAlignment",
    "Windows.UI.Xaml.RoutedEventArgs",
    "Windows.UI.Xaml.SizeChangedEventArgs",
    "Windows.UI.Xaml.SizeChangedEventHandler",
    "Windows.UI.Xaml.TextAlignment",
    "Windows.UI.Xaml.Thickness",
    "Windows.UI.Xaml.UIElement",
    "Windows.UI.Xaml.VerticalAlignment",
    "Windows.UI.Xaml.Visibility",
    "Windows.UI.Xaml.XamlRoot",
    "Windows.UI.Xaml.XamlRootChangedEventArgs",
    "Windows.UI.Xaml.Controls.Border",
    "Windows.UI.Xaml.Controls.ColumnDefinition",
    "Windows.UI.Xaml.Controls.ColumnDefinitionCollection",
    "Windows.UI.Xaml.Controls.ContentControl",
    "Windows.UI.Xaml.Controls.Control",
    "Windows.UI.Xaml.Controls.Grid",
    "Windows.UI.Xaml.Controls.Image",
    "Windows.UI.Xaml.Controls.Panel",
    "Windows.UI.Xaml.Controls.StackPanel",
    "Windows.UI.Xaml.Controls.TextBlock",
    "Windows.UI.Xaml.Controls.ToolTip",
    "Windows.UI.Xaml.Controls.ToolTipService",
    "Windows.UI.Xaml.Controls.UIElementCollection",
    "Windows.UI.Xaml.Controls.Primitives.PlacementMode",
    "Windows.UI.Xaml.Hosting.DesktopWindowXamlSource",
    "Windows.UI.Xaml.Input.Pointer",
    "Windows.UI.Xaml.Input.PointerEventHandler",
    "Windows.UI.Xaml.Input.PointerRoutedEventArgs",
    "Windows.UI.Xaml.Media.Brush",
    "Windows.UI.Xaml.Media.GeneralTransform",
    "Windows.UI.Xaml.Media.ImageSource",
    "Windows.UI.Xaml.Media.SolidColorBrush",
    "Windows.UI.Xaml.Media.Stretch",
    "Windows.UI.Xaml.Media.VisualTreeHelper",
    "Windows.UI.Xaml.Shapes.Shape",
    "Windows.UI.Xaml.Media.Imaging.BitmapSource",
    "Windows.UI.Xaml.Media.Imaging.WriteableBitmap",
];

/// What comes from the `windows` crate instead.
const REFERENCED: &[&str] = &[
    "windows,skip-root,Windows.Foundation",
    "windows,skip-root,Windows.Storage",
    "windows,skip-root,Windows.UI.Color",
    "windows,skip-root,Windows.UI.Core",
    "windows,skip-root,Windows.UI.Input",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out = format!("{}/xaml.rs", std::env::var("OUT_DIR").unwrap());
    let mut args = vec!["--out", &out, "--flat", "--no-allow"];
    for namespace in REFERENCED {
        args.extend(["--reference", namespace]);
    }
    args.push("--filter");
    args.extend(TYPES);
    // The returned warnings list the methods left out. Real errors panic.
    let _ = windows_bindgen::bindgen(args);
}
