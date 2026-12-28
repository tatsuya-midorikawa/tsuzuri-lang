# Win32 Metadata Test Fixture (W27)

`Fixture.winmd` is compiled from `Fixture.cs` with the C# compiler so `src/winmd.rs` and
`src/bindgen_winmd.rs` are tested against an independent compiler's ECMA-335 output.

To regenerate `Fixture.winmd` on Windows:

```powershell
& "C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /target:library /unsafe /out:tests\fixtures\winmd\Fixture.winmd tests\fixtures\winmd\Fixture.cs
```

To regenerate `SharedCount.winmd` (GC69) with `csc.exe` on Windows:

```powershell
& "C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /target:library /unsafe /out:tests\fixtures\winmd\SharedCount.winmd tests\fixtures\winmd\Fixture.cs tests\fixtures\winmd\SharedCount.cs
```

To regenerate `Arch.winmd` (GC74) with `csc.exe` on Windows (then align the duplicate constant name):

```powershell
& "C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /target:library /unsafe /out:tests\fixtures\winmd\Arch.winmd tests\fixtures\winmd\Arch.cs
perl -pi -e 's/ALIGN_OF_B/ALIGN_OF_A/' tests/fixtures/winmd/Arch.winmd
```

To regenerate `ForeignAttributes.winmd` (GC75) with `csc.exe` on Windows:

```powershell
& "C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /target:library /unsafe /out:tests\fixtures\winmd\ForeignAttributes.winmd tests\fixtures\winmd\ForeignAttributes.cs
```

To regenerate `Names.winmd` (GC76) with `csc.exe` on Windows:

```powershell
& "C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /target:library /unsafe /out:tests\fixtures\winmd\Names.winmd tests\fixtures\winmd\Names.cs
```

`Limits.winmd` (GC73) corresponds to `Limits.cs` (with 4,096 / 4,097 `int` fields, 2,048 / 2,049 `HWND` fields, and 128 / 129 parameter signatures expanded in metadata).

To regenerate `StdNames.winmd` (GD37) with `csc.exe` on Windows:

```powershell
& "C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /target:library /unsafe /out:tests\fixtures\winmd\StdNames.winmd tests\fixtures\winmd\Fixture.cs tests\fixtures\winmd\StdNames.cs
```

Then update `FIXTURE_SHA256` in `tests/bindgen_winmd.rs` if `Fixture.cs` changed.
