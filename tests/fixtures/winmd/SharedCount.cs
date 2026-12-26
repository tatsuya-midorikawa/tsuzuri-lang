namespace Windows.Win32.Graphics.Poly
{
    using global::System.Runtime.InteropServices;
    using Windows.Win32.Foundation.Metadata;

    public static unsafe class Apis
    {
        // result and source both hold count elements.
        [DllImport("poly.dll", ExactSpelling = true)]
        public static extern int ScaleInto(
            [Out][NativeArrayInfo(CountParamIndex = 2)] int* result,
            [In][Const][NativeArrayInfo(CountParamIndex = 2)] int* source,
            int count);

        [DllImport("poly.dll", ExactSpelling = true)]
        public static extern int TextAndWidths(
            [Out][NativeArrayInfo(CountParamIndex = 2)] int* widths,
            [Out][NativeArrayInfo(CountParamIndex = 2)] Windows.Win32.Foundation.PWSTR text,
            uint count);

        [DllImport("poly.dll", ExactSpelling = true)]
        public static extern int CountFirst(
            int count,
            [Out][NativeArrayInfo(CountParamIndex = 0)] int* result,
            [In][Const][NativeArrayInfo(CountParamIndex = 0)] int* source);

        [DllImport("poly.dll", ExactSpelling = true)]
        public static extern int OneBuffer(
            [In][Const][NativeArrayInfo(CountParamIndex = 1)] int* source,
            int count);
    }
}
