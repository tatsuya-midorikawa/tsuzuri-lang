// Reference C# source for Limits.winmd (GC73).
// Covers: struct > 64 KiB (fixed arrays, 4097 ints, 2049 handles, nested) + exact controls,
// out-of-range [Constant] values + in-range controls, conflicting entry points across
// same/different namespaces + RAIIFree + same-ABI controls, and >128-parameter functions,
// COM methods, and delegates + 128-parameter / absorbed-count controls.
namespace Windows.Win32.Foundation.Metadata
{
    public sealed class NativeTypedefAttribute : System.Attribute { }
    public sealed class RAIIFreeAttribute : System.Attribute { public RAIIFreeAttribute(string name) { } }
    public sealed class ConstantAttribute : System.Attribute { public ConstantAttribute(string value) { } }
    public sealed class NativeArrayInfoAttribute : System.Attribute { public short CountParamIndex; }
    public sealed class GuidAttribute : System.Attribute
    {
        public GuidAttribute(uint a, ushort b, ushort c, byte d, byte e, byte f, byte g, byte h, byte i, byte j, byte k) { }
    }
}
namespace Windows.Win32.Foundation
{
    using Windows.Win32.Foundation.Metadata;
    [NativeTypedef] public unsafe struct HWND { public void* Value; }
    [NativeTypedef] public struct BOOLEAN { public byte Value; }
    [NativeTypedef] public struct HRESULT { public int Value; }
}
namespace Windows.Win32.System.Com
{
    using Windows.Win32.Foundation.Metadata;
    [Guid(0x00000000, 0x0000, 0x0000, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46)]
    public interface IUnknown { }
}
namespace Windows.Win32.Shapes
{
    using global::System.Runtime.InteropServices;
    using Windows.Win32.Foundation;
    using Windows.Win32.Foundation.Metadata;
    using Windows.Win32.System.Com;

    [NativeTypedef][RAIIFree("FreeConflict")] public struct HBadOwned { public nint Value; }

    [StructLayout(LayoutKind.Sequential)] public unsafe struct FRAME_TABLE { public fixed long a[5000]; public fixed long b[5000]; }
    [StructLayout(LayoutKind.Sequential)] public unsafe struct OK_ARRAYS { public fixed long a[4000]; public fixed long b[4000]; }
    [StructLayout(LayoutKind.Sequential)] public unsafe struct HALF_TABLE { public fixed long a[5000]; }
    [StructLayout(LayoutKind.Sequential)] public struct NESTED_BIG { public HALF_TABLE a; public HALF_TABLE b; }
    // TOO_MANY_INTS has 4097 int fields (f0..f4096); EXACT_INTS has 4096 (f0..f4095).
    // TOO_MANY_HANDLES has 2049 HWND fields (h0..h2048); EXACT_HANDLES has 2048 (h0..h2047).
    [UnmanagedFunctionPointer(CallingConvention.Winapi)] public delegate int WIDE_CB(/* 129 ints */);
    [UnmanagedFunctionPointer(CallingConvention.Winapi)] public delegate int OK_CB(/* 128 ints */);
    [Guid(0x11111111, 0x2222, 0x3333, 0x44, 0x44, 0x55, 0x55, 0x55, 0x55, 0x55, 0x01)]
    public interface IWideCom : IUnknown { int TooMany(/* 129 ints */); }
    [Guid(0x11111111, 0x2222, 0x3333, 0x44, 0x44, 0x55, 0x55, 0x55, 0x55, 0x55, 0x02)]
    public interface IOkCom : IUnknown { int Exact128(/* 128 ints */); }

    public static class Apis
    {
        [Constant("256")] public static readonly BOOLEAN FLAG;
        [Constant("2147942405")] public static readonly HRESULT BAD_HRESULT;
        [Constant("-2147024891")] public static readonly HRESULT OK_HRESULT;
        public const uint OTHER = 1;
        [DllImport("USER32.dll", EntryPoint = "Transfer")] public static extern int TransferInt(int value);
        [DllImport("USER32.dll", EntryPoint = "Transfer")] public static extern int TransferReal(double value);
        [DllImport("USER32.dll", EntryPoint = "CrossSym")] public static extern int CrossFirst(int value);
        [DllImport("USER32.dll", EntryPoint = "SharedFree")] public static extern int A_KeepFree(int value);
        [DllImport("USER32.dll", EntryPoint = "SharedFree")] public static extern int FreeConflict(HBadOwned h);
        [DllImport("USER32.dll", EntryPoint = "SameWord64")] public static extern int SameHandle(HWND h);
        [DllImport("USER32.dll", EntryPoint = "SameWord64")] public static extern int SameLong(long v);
        [DllImport("USER32.dll", EntryPoint = "SameWord64")] public static extern int SameUlong(ulong v);
        [DllImport("USER32.dll")] public static extern int Wide(/* 129 ints */);
        [DllImport("USER32.dll")] public static extern int Ok128(/* 128 ints */);
        [DllImport("USER32.dll")] public static unsafe extern int Ok129WithCount([NativeArrayInfo(CountParamIndex = 1)] int* buf, int len /*, 127 ints */);
    }
}
namespace Windows.Win32.ShapesExtra
{
    using global::System.Runtime.InteropServices;
    public static class Apis
    {
        [DllImport("USER32.dll", EntryPoint = "CrossSym")] public static extern int CrossSecond(double value);
    }
}
