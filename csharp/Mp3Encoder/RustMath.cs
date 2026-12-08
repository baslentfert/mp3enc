using System.Globalization;

namespace Mp3Encoder;

/// <summary>Helpers that reproduce Rust numeric semantics exactly.</summary>
public static class RustMath
{
    /// <summary>Rust `f64 as i32`: saturating, NaN → 0.</summary>
    public static int F64ToI32(double x)
    {
        if (double.IsNaN(x)) return 0;
        if (x >= int.MaxValue) return int.MaxValue;
        if (x <= int.MinValue) return int.MinValue;
        return (int)x;
    }

    /// <summary>Rust `f64 as i64`: saturating, NaN → 0.</summary>
    public static long F64ToI64(double x)
    {
        if (double.IsNaN(x)) return 0;
        if (x >= long.MaxValue) return long.MaxValue;
        if (x <= long.MinValue) return long.MinValue;
        return (long)x;
    }

    /// <summary>Rust f64::round: half away from zero.</summary>
    public static double Round(double x) => Math.Round(x, MidpointRounding.AwayFromZero);

    /// <summary>Rust f64::min: a NaN operand is ignored (Math.Min would propagate it).</summary>
    public static double FMin(double a, double b) => double.IsNaN(a) ? b : double.IsNaN(b) ? a : Math.Min(a, b);

    /// <summary>Rust f64::max: a NaN operand is ignored (Math.Max would propagate it).</summary>
    public static double FMax(double a, double b) => double.IsNaN(a) ? b : double.IsNaN(b) ? a : Math.Max(a, b);

    /// <summary>Rust `f64 as u8`: saturating, NaN → 0.</summary>
    public static byte F64ToU8(double x) => double.IsNaN(x) || x <= 0 ? (byte)0 : x >= 255 ? (byte)255 : (byte)x;

    public static bool ParseU32(string s, out uint v)
    {
        // Rust's u32::from_str: optional '+', then decimal digits only.
        var t = s.StartsWith('+') ? s[1..] : s;
        v = 0;
        return t.Length > 0 && uint.TryParse(t, NumberStyles.None, CultureInfo.InvariantCulture, out v);
    }

    public static bool ParseF64(string s, out double v)
    {
        // Rust's f64::from_str grammar: [+-] then inf | infinity | nan (any case) or a decimal
        // number with optional exponent; no whitespace, no thousands separators.
        v = 0;
        string body = s.Length > 0 && (s[0] == '+' || s[0] == '-') ? s[1..] : s;
        double sign = s.StartsWith('-') ? -1.0 : 1.0;
        switch (body.ToUpperInvariant())
        {
            case "INF":
            case "INFINITY":
                v = sign * double.PositiveInfinity;
                return true;
            case "NAN":
                v = double.NaN;
                return true;
        }
        if (!System.Text.RegularExpressions.Regex.IsMatch(body, @"^([0-9]+\.?[0-9]*|\.[0-9]+)([eE][+-]?[0-9]+)?$"))
            return false;
        return double.TryParse(s, NumberStyles.Float & ~(NumberStyles.AllowLeadingWhite | NumberStyles.AllowTrailingWhite),
            CultureInfo.InvariantCulture, out v);
    }
}
