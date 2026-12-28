namespace Windows.Win32.Foundation.Metadata
{
    public enum Architecture { X86 = 1, X64 = 2, Arm64 = 4 }
    public sealed class SupportedArchitectureAttribute : System.Attribute
    {
        public SupportedArchitectureAttribute(Architecture value) { }
    }
    public sealed class AnsiAttribute : System.Attribute { }
}
namespace Windows.Win32.Probe
{
    using global::System.Runtime.InteropServices;
    using Windows.Win32.Foundation.Metadata;
    using Architecture = Windows.Win32.Foundation.Metadata.Architecture;
    public static class Apis
    {
        [SupportedArchitecture(Architecture.X86)] public const uint ALIGN_OF_A = 8;
        [SupportedArchitecture(Architecture.X64 | Architecture.Arm64)] public const uint ALIGN_OF_B = 16;
        [SupportedArchitecture(Architecture.X64)] public const uint ONLY_X64 = 64;

        [SupportedArchitecture(Architecture.X86)][DllImport("USER32.dll", ExactSpelling = true)]
        public static extern int QueryArea(int id);
        [SupportedArchitecture(Architecture.X64 | Architecture.Arm64)][DllImport("USER32.dll", ExactSpelling = true)]
        public static extern int QueryArea(long id);

        [Ansi][DllImport("USER32.dll", ExactSpelling = true)] public static extern int openPath(int id);
        [DllImport("USER32.dll", ExactSpelling = true)] public static extern int open_path(int id);
    }
}
