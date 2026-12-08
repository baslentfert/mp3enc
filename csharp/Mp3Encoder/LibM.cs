using System.Runtime.InteropServices;

namespace Mp3Encoder;

/// <summary>
/// The Rust build never calls <c>pow</c> for a constant base: LLVM's libcall simplifier rewrites
/// <c>2f64.powf(x)</c> to <c>exp2(x)</c> and <c>10f64.powf(x)</c> to <c>exp10(x)</c> (macOS:
/// <c>__exp10</c>; see <c>nm -u mp3enc-rust</c>). Those differ from <c>pow</c> by 1 ulp on ~0.2 % of
/// inputs, so for bit-identical output the C# port calls the same libm entry points.
/// Math.Pow/Exp/Log/Log10/Log2/Sin/Cos/Atan/Sqrt already go to the same platform libm as Rust
/// (verified bit for bit on 400 000 inputs each on macOS arm64).
/// </summary>
internal static unsafe class LibM
{
    // Resolved once at startup (a direct [LibraryImport] per platform would make the JIT bind
    // every platform's import in the calling method).
    private static readonly delegate* unmanaged[SuppressGCTransition]<double, double> s_exp10 = Resolve("__exp10", "exp10");
    private static readonly delegate* unmanaged[SuppressGCTransition]<double, double> s_exp2 = Resolve("exp2", "exp2");

    private static delegate* unmanaged[SuppressGCTransition]<double, double> Resolve(string darwin, string glibc)
    {
        string? lib = OperatingSystem.IsMacOS() ? "libSystem.B.dylib" : OperatingSystem.IsLinux() ? "libm.so.6" : null;
        if (lib == null || !NativeLibrary.TryLoad(lib, out IntPtr h)) return null;
        string name = OperatingSystem.IsMacOS() ? darwin : glibc;
        return NativeLibrary.TryGetExport(h, name, out IntPtr f)
            ? (delegate* unmanaged[SuppressGCTransition]<double, double>)f
            : null;
    }

    /// <summary>10^x as Rust's <c>10f64.powf(x)</c> computes it (Windows CRT has no exp10: pow, as LLVM).</summary>
    public static double Exp10(double x) => s_exp10 != null ? s_exp10(x) : Math.Pow(10.0, x);

    /// <summary>2^x as Rust's <c>2f64.powf(x)</c> computes it.</summary>
    public static double Exp2(double x) => s_exp2 != null ? s_exp2(x) : Math.Pow(2.0, x);
}
