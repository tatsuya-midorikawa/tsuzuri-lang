namespace Windows.Win32.Foundation.Metadata
{
    public sealed class NativeTypedefAttribute : System.Attribute { }
    public sealed class GuidAttribute : System.Attribute
    {
        public GuidAttribute(uint a, ushort b, ushort c, byte d, byte e, byte f, byte g, byte h, byte i, byte j, byte k) { }
    }
}
namespace Windows.Win32.System.Com
{
    using Windows.Win32.Foundation.Metadata;
    [Guid(0x00000000, 0x0000, 0x0000, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46)]
    public interface IUnknown { }
}
namespace Windows.Win32.Probe
{
    using global::System.Runtime.InteropServices;
    public enum MODE : uint { LIMIT = 1 }
    public struct Item_Data { public int a; }
    public struct ItemData { public long b; }
    public struct Size { public int cbSize; public int cb_size; }
    public static class Apis
    {
        public const uint LIMIT = 9;
        [DllImport("USER32.dll", ExactSpelling = true)] public static extern int OpenPath(int id);
        [DllImport("USER32.dll", ExactSpelling = true)] public static extern int open_path(int id);
        [DllImport("USER32.dll", ExactSpelling = true)] public static extern int SetMode(MODE m);
        [DllImport("USER32.dll", ExactSpelling = true)] public static extern int UseA(Item_Data a);
        [DllImport("USER32.dll", ExactSpelling = true)] public static extern int UseB(ItemData b);
        [DllImport("USER32.dll", ExactSpelling = true)] public static extern int closePath(string name);
        [DllImport("USER32.dll", ExactSpelling = true)] public static extern int close_path(int id);
    }
}
namespace Windows.Win32.ProbeTypes
{
    using global::System.Runtime.InteropServices;
    using Windows.Win32.Foundation.Metadata;
    using Windows.Win32.System.Com;

    [NativeTypedef] public unsafe struct HToken { public void* Value; }
    [NativeTypedef] public unsafe struct H_Token { public void* Value; }

    [UnmanagedFunctionPointer(CallingConvention.Winapi)] public delegate int CallBack(int x);
    [UnmanagedFunctionPointer(CallingConvention.Winapi)] public delegate int Call_Back(int x);

    [Guid(0x11111111, 0x1111, 0x1111, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11)]
    public interface INode : IUnknown { int Ping(); }
    [Guid(0x22222222, 0x2222, 0x2222, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22)]
    public interface I_Node : IUnknown { int Pong(); }
    [Guid(0x33333333, 0x3333, 0x3333, 0x33, 0x33, 0x33, 0x33, 0x33, 0x33, 0x33, 0x33)]
    public interface INodeChild : I_Node { int Child(); }
}
