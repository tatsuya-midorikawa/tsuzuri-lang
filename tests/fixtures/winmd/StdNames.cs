namespace Windows.Win32.Names.A
{
    using global::System.Runtime.InteropServices;
    using Windows.Win32.Foundation;
    using Windows.Win32.Foundation.Metadata;
    public struct Maybe { public int x; }
    public static class Apis
    {
        [DllImport("USER32.dll")]
        public static extern int Show([In][Const][Optional] PWSTR text, Maybe value);
    }
}
namespace Windows.Win32.Names.B
{
    using global::System.Runtime.InteropServices;
    using Windows.Win32.Foundation;
    using Windows.Win32.Foundation.Metadata;
    public struct Result { public int x; }
    [Guid(0x11111112, 0x2222, 0x3333, 0x44, 0x44, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55)]
    public unsafe interface INamed : Windows.Win32.System.Com.IUnknown
    {
        HRESULT GetName([Out] PWSTR* name);
    }
}
namespace Windows.Win32.Names.C
{
    using Windows.Win32.Foundation;
    public struct ExternAddr { public int x; }
    public struct NMHDR { public HWND hwndFrom; public ulong idFrom; public uint code; }
}
namespace Windows.Win32.Names.D
{
    using global::System.Runtime.InteropServices;
    using Windows.Win32.Foundation;
    using Windows.Win32.Foundation.Metadata;
    public struct ZString { public int x; }
    public static class Apis
    {
        [DllImport("USER32.dll")]
        public static extern int Show([In][Const] PWSTR text, ZString value);
    }
}
namespace Windows.Win32.Names.E
{
    using global::System.Runtime.InteropServices;
    using Windows.Win32.Foundation.Metadata;
    [NativeTypedef][InvalidHandleValue(0)]
    public struct Maybe { public nint Value; }
    public static class Apis
    {
        [DllImport("USER32.dll")]
        public static extern int Use([Optional] Maybe value);
    }
}
