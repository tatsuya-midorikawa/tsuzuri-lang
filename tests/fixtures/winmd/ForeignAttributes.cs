namespace Vendor
{
    public sealed class TagsAttribute : System.Attribute
    {
        public TagsAttribute(int[] ids) { }
    }
    public sealed class NamedTagsAttribute : System.Attribute
    {
        public string[] Names { get; set; }
    }
    public sealed class BoxedAttribute : System.Attribute
    {
        public BoxedAttribute(object value) { }
    }
}
namespace System.Runtime.CompilerServices
{
    public sealed class TupleElementNamesAttribute : System.Attribute
    {
        public TupleElementNamesAttribute(string[] transformNames) { }
    }
}
namespace Windows.Win32.Unrelated
{
    [Vendor.Tags(new[] { 1, 2 })]
    public struct NOT_REQUESTED { public int x; }

    [Vendor.NamedTags(Names = new[] { "a" })]
    public struct NOT_REQUESTED_NAMED { public int x; }

    [Vendor.Boxed(1)]
    public struct NOT_REQUESTED_OBJECT { public int x; }

    public struct NOT_REQUESTED_TUPLE
    {
        [System.Runtime.CompilerServices.TupleElementNames(new[] { "width", "height" })]
        public long size;
    }
}
namespace Windows.Win32.Wanted
{
    public static class Apis
    {
        public const uint WANTED = 7;
    }
}
