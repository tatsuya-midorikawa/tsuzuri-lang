// `tsuzuri bindgen --objc` (M07) against the real macOS SDK.
//
// 1. Copies tests/fixtures/bindgen_objc/Fixture.h into a framework, generates from api.txt, and
//    compares Fixture.tz with the hand-written Fixture.tz.expected (the `// sdk:` and `// clang:`
//    lines and the list's SHA-256 are filled in). Foundation.tz holds only the bodyless SDK classes and
//    protocol that the closure names. Both type-check.
// 2. Generates the ticket's AppKit list, checks that NSWindow's frame returns the C-layout CGRect
//    record, and runs a program that opens and closes a window headless: exit code 0, no process left.
//    The project names no framework: `NSApplication.shared_application` and `NSWindow.alloc` read
//    the class objects, so the classes' `@link(framework = "AppKit")` links it (M24).
//
// Everything is written under target/scratch/ and removed. Other hosts print a skip line and exit 0.
//
// Usage: node tests/bindgen_objc.mjs <path/to/tsuzuri>
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const compiler = resolve(process.argv[2] ?? "target/debug/tsuzuri");
const repository = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const fixtures = join(repository, "tests", "fixtures", "bindgen_objc");

if (process.platform !== "darwin") {
  console.log("bindgen_objc: skipped: needs macOS");
  process.exit(0);
}
const sdk = spawnSync("xcrun", ["--show-sdk-path"], { encoding: "utf8" });
if (sdk.status !== 0) {
  console.log("bindgen_objc: skipped: needs macOS and its SDK (xcrun --show-sdk-path failed)");
  process.exit(0);
}

function run(args, options = {}) {
  const started = Date.now();
  const result = spawnSync(compiler, args, {
    encoding: "utf8",
    timeout: options.timeout ?? 300_000,
    maxBuffer: 64 * 1024 * 1024,
    cwd: options.cwd,
  });
  assert.ifError(result.error);
  const expected = options.status ?? 0;
  assert.equal(result.status, expected, `tsuzuri ${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
  return { ...result, seconds: (Date.now() - started) / 1000 };
}

function warnings(stderr) {
  const shown = stderr.split("\n").filter((line) => line.includes("warning[W2002]")).length;
  const more = /warning: (\d+) more warnings not shown/.exec(stderr);
  return shown + (more ? Number(more[1]) : 0);
}

const scratch = join(repository, "target", "scratch", `bindgen-objc-${process.pid}`);
rmSync(scratch, { recursive: true, force: true });
mkdirSync(scratch, { recursive: true });
try {
  // 1. The fixture framework.
  const headers = join(scratch, "frameworks", "Fixture.framework", "Headers");
  mkdirSync(headers, { recursive: true });
  copyFileSync(join(fixtures, "Fixture.h"), join(headers, "Fixture.h"));
  const api = join(fixtures, "api.txt");
  const app = join(scratch, "fixture-app");
  mkdirSync(app, { recursive: true });
  const fixture = run([
    "bindgen", "--objc", "--framework", "Fixture", "-F", join(scratch, "frameworks"),
    "--api", api, "-o", join(app, "Apple"),
  ]);
  const generated = readFileSync(join(app, "Apple", "Fixture.tz"), "utf8");
  const sdkLine = /^\/\/ sdk: (.*)$/m.exec(generated)?.[1];
  const clangLine = /^\/\/ clang: (.*)$/m.exec(generated)?.[1];
  assert.ok(sdkLine && clangLine, generated);
  const sha = createHash("sha256").update(readFileSync(api)).digest("hex");
  const expected = readFileSync(join(fixtures, "Fixture.tz.expected"), "utf8")
    .replace("<SDK>", sdkLine)
    .replace("<CLANG>", clangLine)
    .replace("<SHA>", sha);
  assert.equal(generated, expected);
  const foundation = readFileSync(join(app, "Apple", "Foundation.tz"), "utf8");
  for (const pattern of [
    /^extern class NSObject : ObjC\.Object$/m,
    /^extern class (sync |main )?NSString : NSObject$/m,
    /^extern class (sync |main )?NSError : NSObject$/m,
    /^extern "NSObject" protocol NSObjectProtocol$/m,
  ]) {
    assert.match(foundation, pattern, foundation);
  }
  // Only bodyless declarations of the SDK: no member, constant, or function of Foundation.
  assert.doesNotMatch(foundation, /^ {4}|^const |^extern "[^"]*" (view |address )?def /m, foundation);
  assert.doesNotMatch(generated + foundation, /^@trusted/m);
  writeFileSync(join(app, "Main.tz"), "def main :: unit -> i32 = \\() -> 0\n");
  run(["check", app]);
  console.log(`bindgen_objc: Fixture.h (${fixture.seconds.toFixed(1)} s, ${warnings(fixture.stderr)} W2002) passed`);

  // 2. The ticket's AppKit list, built and run headless.
  const window = join(scratch, "window-app");
  mkdirSync(window, { recursive: true });
  writeFileSync(join(scratch, "api.txt"), "NSObject\nNSApplication\nNSWindow\nNSString\nNSApplicationActivationPolicy\n");
  const appkit = run(["bindgen", "--objc", "--framework", "AppKit", "--api", join(scratch, "api.txt"), "-o", join(window, "Apple")]);
  const appkitText = readFileSync(join(window, "Apple", "AppKit.tz"), "utf8");
  const rect = /^ {4}frame :: unit -> (\w+)\.CGRect$/m.exec(appkitText);
  assert.ok(rect, "NSWindow.frame returns the CGRect record");
  assert.match(appkitText, /^@link\(framework = "AppKit"\)\nextern class (main |sync )?NSWindow : /m);
  assert.doesNotMatch(appkitText, /^\/\/ link: extern class/m);
  const rectModule = readFileSync(join(window, "Apple", `${rect[1]}.tz`), "utf8");
  assert.match(rectModule, /^@c_layout\nrecord CGRect \{ origin: CGPoint, size: CGSize \}$/m);
  writeFileSync(join(window, "Tsuzuri.toml"), "[package]\nname = \"window\"\nversion = \"0.1.0\"\n");
  writeFileSync(join(window, "Main.tz"), `def show :: Apple::AppKit.NSWindow -> i32 = \\window ->
    Apple::AppKit.NSWindow.set_released_when_closed (ref window) false
    Apple::AppKit.NSWindow.set_alpha_value (ref window) 0.0
    let title: Apple::Foundation.NSString = ObjC.literal "Tsuzuri"
    Apple::AppKit.NSWindow.set_title (ref window) (ref title)
    Apple::AppKit.NSWindow.order_front (ref window) None
    let got = Apple::AppKit.NSWindow.title (ref window)
    let same = Apple::Foundation.NSString.is_equal_to_string (ref got) (ref title)
    Apple::AppKit.NSWindow.close (ref window)
    if same then 0 else 1

def main :: unit -> i32 = \\() ->
    let app = Apple::AppKit.NSApplication.shared_application ()
    let _ = Apple::AppKit.NSApplication.set_activation_policy (ref app) Apple::AppKit.NSApplicationActivationPolicyAccessory
    match Apple::AppKit.NSWindow.alloc () with
    | Maybe.None -> 2
    | Maybe.Some raw ->
        match Apple::AppKit.NSWindow.init raw with
        | Maybe.None -> 3
        | Maybe.Some window -> show window
`);
  run(["check", window]);
  const executable = join(scratch, "window");
  run(["build", window, "-o", executable]);
  const started = spawnSync("perl", ["-e", "alarm 15; exec @ARGV", executable], { encoding: "utf8", timeout: 30_000 });
  assert.ifError(started.error);
  assert.equal(started.status, 0, `${started.stdout}\n${started.stderr}`);
  const left = spawnSync("pgrep", ["-f", executable], { encoding: "utf8" });
  assert.equal(left.stdout.trim(), "", "no process of the window program is left");
  const lines = (name) => readFileSync(join(window, "Apple", name), "utf8").split("\n").length;
  console.log(
    `bindgen_objc: AppKit list (${appkit.seconds.toFixed(1)} s, AppKit.tz ${lines("AppKit.tz")} lines, Foundation.tz ${lines("Foundation.tz")} lines, ${warnings(appkit.stderr)} W2002) built and ran headless: passed`,
  );

  // 3. GD32: umbrella-ordered headers + availability, protocol/class redeclarations, and empty selector parts.
  const orderHeaders = join(scratch, "frameworks", "Order.framework", "Headers");
  mkdirSync(orderHeaders, { recursive: true });
  writeFileSync(
    join(orderHeaders, "Order.h"),
    "#import <Foundation/Foundation.h>\n#import <Order/Item.h>\n",
  );
  writeFileSync(
    join(orderHeaders, "Item.h"),
    "API_AVAILABLE(macos(14.0))\n@interface Item : NSObject\n@end\n",
  );
  const orderApp = join(scratch, "order-app");
  mkdirSync(orderApp, { recursive: true });
  writeFileSync(join(scratch, "order.api"), "Item\n");
  run([
    "bindgen", "--objc", "--framework", "Order", "-F", join(scratch, "frameworks"),
    "--api", join(scratch, "order.api"), "-o", join(orderApp, "Apple"),
  ]);
  const orderTz = readFileSync(join(orderApp, "Apple", "Order.tz"), "utf8");
  assert.match(orderTz, /^@weak\n@link\(framework = "Order"\)\nextern class Item : Foundation\.NSObject/m, orderTz);
  writeFileSync(join(orderApp, "Main.tz"), "def main :: unit -> i32 = \\() -> 0\n");
  run(["check", orderApp]);

  const miniHeaders = join(scratch, "frameworks", "Mini.framework", "Headers");
  mkdirSync(miniHeaders, { recursive: true });
  writeFileSync(
    join(miniHeaders, "Mini.h"),
    `#import <Foundation/Foundation.h>
NS_ASSUME_NONNULL_BEGIN
@protocol Sized <NSObject>
@property (readonly) NSUInteger byteCount;
@optional
- (NSUInteger)optSize;
@required
- (NSUInteger)reqSize;
@end
@protocol Buffer <Sized>
@property (readonly) NSUInteger byteCount;
@required
- (NSUInteger)optSize;
@optional
- (NSUInteger)reqSize;
@end

@interface Root : NSObject
- (void)setLabel:(NSString *)label;
@end
@interface Middle : Root
- (void)setLabel:(nullable NSString *)label;
@end
@interface Leaf : Middle
- (void)setLabel:(nullable NSString *)label;
@end
@interface Revert : Middle
- (void)setLabel:(NSString *)label;
@end

@interface Curve : NSObject
- (instancetype)initWithPoints:(float)a :(float)b;
@end
NS_ASSUME_NONNULL_END
`,
  );
  const miniApp = join(scratch, "mini-app");
  mkdirSync(miniApp, { recursive: true });
  writeFileSync(
    join(scratch, "mini.api"),
    "@protocol Sized\n@protocol Buffer\nRoot\nMiddle\nLeaf\nRevert\nCurve\n",
  );
  const miniGen = run([
    "bindgen", "--objc", "--framework", "Mini", "-F", join(scratch, "frameworks"),
    "--api", join(scratch, "mini.api"), "-o", join(miniApp, "Apple"),
  ]);
  assert.equal(warnings(miniGen.stderr), 1, miniGen.stderr);
  const miniTz = readFileSync(join(miniApp, "Apple", "Mini.tz"), "utf8");
  assert.match(miniTz, /\/\/ skipped initWithPoints::::? selector with an empty part/, miniTz);
  writeFileSync(join(miniApp, "Main.tz"), "def main :: unit -> i32 = \\() -> 0\n");
  run(["check", miniApp]);

  const sdkCases = [
    ["Foundation", "NSURLSessionConfiguration\n"],
    ["Metal", "@protocol MTLAllocation\n@protocol MTLResource\n"],
    ["AppKit", "NSCell\nNSButtonCell\nNSPopUpButtonCell\n"],
    ["QuartzCore", "CAMediaTimingFunction\n"],
  ];
  for (const [fw, apiContent] of sdkCases) {
    const dir = join(scratch, `sdk-${fw}`);
    mkdirSync(dir, { recursive: true });
    const list = join(scratch, `sdk-${fw}.api`);
    writeFileSync(list, apiContent);
    run(["bindgen", "--objc", "--framework", fw, "--api", list, "-o", join(dir, "Apple")]);
    writeFileSync(join(dir, "Main.tz"), "def main :: unit -> i32 = \\() -> 0\n");
    run(["check", dir]);
  }
  console.log("bindgen_objc: GD32 Order, Mini, and macOS SDK regression cases passed");
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
