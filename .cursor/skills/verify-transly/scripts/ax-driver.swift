// PID-targeted accessibility driver for a dev-run Transly window.
//
// Why a fork of frontend/tests/e2e-runner/ui-driver.swift: that driver finds the
// app by bundle id `com.transly.app`, and a `cargo tauri dev` binary has no
// LaunchServices bundle record (only an embedded plist). Once the user's own
// Transly instance is open, a bundle-id lookup is ambiguous and `.first` may
// resolve to *their* window. This copy takes the pid this verification run
// launched, verifies the executable, and refuses to type or click while another
// process owns the frontmost window.
//
//   TRANSLY_VERIFY_PID=<pid> [TRANSLY_VERIFY_APP=<abs path>]
//   [TRANSLY_VERIFY_WINDOW=<title substring>] ax-driver <cmd> [args]
//
//   TRANSLY_VERIFY_WINDOW selects the window every command acts on. Unset means
//   the main (largest) window. With it set, actions raise that window and refuse
//   unless it, not merely the pid, owns the front. Use it to drive a second
//   window such as Preferences; an unmatched title is exit 2, never a fallback.
//
//   frontmost            print "pid=<n> ours=<true|false>" for the frontmost layer-0 window
//   path                 print the target executable path
//   window               print "<id> <x> <y> <w> <h>" of the target window
//   windows              print "<title> | <x>,<y> | <w>x<h> | <cgid>" for every window
//   move <x> <y>         move that window (keeps a shared desktop legible)
//   dump                 print "role | title | description | placeholder | value"
//   texts                print every AXStaticText value, one per line
//   buttons              print AXButton / AXLink rows
//   rect <needle>        print the geometry of every element matching <needle>
//   click <needle>       click the centre of the best matching control
//   clickat <x> <y>      click a screen point (ownership-guarded)
//   hover <x> <y>        move the pointer without pressing (ownership-guarded)
//   drag <x1> <y1> <x2> <y2>   drag the left button; the source app must be
//                        frontmost (not ownership-guarded)
//   focus <needle>       focus the first matching element
//   type-into <needle> <text>   focus that field, select all, type <text>
//   selectall            send cmd+a to the focused field
//   raise                bring the target to the front and prove it is there
//   scroll <dx> <phase> <momentum>   post one continuous scroll event with the
//                        given CGScrollPhase bits (began 1, changed 2, ended 4,
//                        cancelled 8); the wheel sign matches DOM deltaX
//   value <needle>       print the AXValue of the first match
//
// Exit codes: 0 done / 2 element or app not found / 3 accessibility unavailable
// / 4 another process owns the frontmost window (refused, nothing sent).

import Cocoa
import ApplicationServices

func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success else {
        return nil
    }
    return value
}

func text(_ element: AXUIElement, _ name: String) -> String {
    if let value = attribute(element, name) as? String { return value }
    if let value = attribute(element, name) as? NSAttributedString { return value.string }
    return ""
}

func children(_ element: AXUIElement) -> [AXUIElement] {
    (attribute(element, kAXChildrenAttribute) as? [AXUIElement]) ?? []
}

struct Found {
    let element: AXUIElement
    let role: String
    let title: String
    let value: String
    let description: String
    let placeholder: String
}

func collect(_ element: AXUIElement, depth: Int = 0, into hits: inout [Found]) {
    guard depth <= 24 else { return }
    hits.append(
        Found(
            element: element,
            role: text(element, kAXRoleAttribute),
            title: text(element, kAXTitleAttribute),
            value: text(element, kAXValueAttribute),
            description: text(element, kAXDescriptionAttribute),
            placeholder: text(element, kAXPlaceholderValueAttribute)
        )
    )
    for child in children(element) { collect(child, depth: depth + 1, into: &hits) }
}

func elements(_ app: NSRunningApplication) -> [Found] {
    var hits: [Found] = []
    // When the caller named a window, read only that window's subtree: two
    // windows of one app can both expose a control with the same label, and a
    // coordinate from the wrong window clicks the wrong thing.
    if let needle = ProcessInfo.processInfo.environment["TRANSLY_VERIFY_WINDOW"],
       !needle.isEmpty,
       let window = appWindows(app).first(where: { windowTitle($0).contains(needle) }) {
        collect(window, into: &hits)
        return hits
    }
    collect(AXUIElementCreateApplication(app.processIdentifier), into: &hits)
    return hits
}

func matches(_ found: Found, _ needle: String) -> Bool {
    found.title.contains(needle)
        || found.value.contains(needle)
        || found.description.contains(needle)
        || found.placeholder.contains(needle)
}

let INTERACTIVE: Set<String> = [
    "AXButton", "AXPopUpButton", "AXCheckBox", "AXTextField", "AXTextArea",
    "AXMenuItem", "AXComboBox", "AXRadioButton", "AXLink",
]

func interactive(_ app: NSRunningApplication, _ needle: String) -> Found? {
    let all = elements(app).filter { matches($0, needle) }
    return all.first(where: { INTERACTIVE.contains($0.role) }) ?? all.first
}

func rank(_ title: String, _ needle: String) -> Int {
    if title == needle { return 0 }
    if title.contains(needle) { return 1 }
    return 2
}

func frame(_ element: AXUIElement) -> (CGPoint, CGSize) {
    var position = CGPoint.zero
    var size = CGSize.zero
    if let value = attribute(element, kAXPositionAttribute) {
        AXValueGetValue(value as! AXValue, .cgPoint, &position)
    }
    if let value = attribute(element, kAXSizeAttribute) {
        AXValueGetValue(value as! AXValue, .cgSize, &size)
    }
    return (position, size)
}

func appWindows(_ app: NSRunningApplication) -> [AXUIElement] {
    let appElement = AXUIElementCreateApplication(app.processIdentifier)
    return (attribute(appElement, kAXWindowsAttribute) as? [AXUIElement]) ?? []
}

func mainWindow(_ app: NSRunningApplication) -> AXUIElement? {
    var best: AXUIElement?
    var bestArea: CGFloat = 0
    for window in appWindows(app) {
        let (_, size) = frame(window)
        let area = size.width * size.height
        if area > bestArea {
            bestArea = area
            best = window
        }
    }
    return best
}

/// The window the caller asked for, by title substring. Unset means the main
/// (largest) window, which is what single-window journeys expect. A
/// `TRANSLY_VERIFY_WINDOW` that matches nothing is an error, never a silent
/// fallback: acting on the wrong window is worse than refusing.
func windowTitle(_ window: AXUIElement) -> String {
    text(window, kAXTitleAttribute)
}

func targetWindow(_ app: NSRunningApplication) -> AXUIElement? {
    guard let needle = ProcessInfo.processInfo.environment["TRANSLY_VERIFY_WINDOW"],
          !needle.isEmpty else {
        return mainWindow(app)
    }
    return appWindows(app).first { windowTitle($0).contains(needle) }
}

/// The CGWindow number for the target window, so `screencapture -l` captures
/// that window and not whichever one the window server lists first.
func cgWindowNumber(_ app: NSRunningApplication, _ window: AXUIElement) -> Int {
    let (position, size) = frame(window)
    let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
    let list = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] ?? []
    for entry in list {
        guard (entry[kCGWindowOwnerPID as String] as? pid_t) == app.processIdentifier,
              (entry[kCGWindowLayer as String] as? Int) == 0,
              let raw = entry[kCGWindowBounds as String] as? [String: CGFloat] else { continue }
        if abs((raw["X"] ?? 0) - position.x) <= 2,
           abs((raw["Y"] ?? 0) - position.y) <= 2,
           abs((raw["Width"] ?? 0) - size.width) <= 2,
           abs((raw["Height"] ?? 0) - size.height) <= 2 {
            return entry[kCGWindowNumber as String] as? Int ?? 0
        }
    }
    return 0
}

/// The frontmost normal window on screen, whoever owns it.
func frontmostWindow() -> (pid: pid_t, bounds: CGRect)? {
    let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
    guard let list = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] else {
        return nil
    }
    for entry in list {
        let layer = entry[kCGWindowLayer as String] as? Int ?? -1
        if layer != 0 { continue }
        let owner = entry[kCGWindowOwnerPID as String] as? pid_t ?? -1
        guard let raw = entry[kCGWindowBounds as String] as? [String: CGFloat] else { continue }
        let bounds = CGRect(
            x: raw["X"] ?? 0,
            y: raw["Y"] ?? 0,
            width: raw["Width"] ?? 0,
            height: raw["Height"] ?? 0
        )
        return (owner, bounds)
    }
    return nil
}

/// True only when a layer-0 window of our pid is the frontmost one.
func oursIsFrontmost(_ pid: pid_t) -> Bool {
    guard let front = frontmostWindow() else { return false }
    return front.pid == pid
}

/// The topmost on-screen window at this point, including always-on-top panels
/// (the subtitle bar is layer > 0, so a layer-0-only lookup would never see it).
func topWindowAt(_ point: CGPoint) -> (pid: pid_t, bounds: CGRect)? {
    let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
    guard let list = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] else {
        return nil
    }
    for entry in list {
        guard (entry[kCGWindowAlpha as String] as? Double ?? 1) > 0.01,
              let raw = entry[kCGWindowBounds as String] as? [String: CGFloat] else { continue }
        let bounds = CGRect(
            x: raw["X"] ?? 0,
            y: raw["Y"] ?? 0,
            width: raw["Width"] ?? 0,
            height: raw["Height"] ?? 0
        )
        if bounds.contains(point) {
            return (entry[kCGWindowOwnerPID as String] as? pid_t ?? -1, bounds)
        }
    }
    return nil
}

/// True when the window covering the target's centre belongs to this pid and
/// has the target's bounds. With several windows open (launcher, Preferences,
/// the always-on-top bar) the pid alone proves nothing.
func targetIsFrontmost(_ app: NSRunningApplication) -> Bool {
    guard let window = targetWindow(app) else { return false }
    let (position, size) = frame(window)
    let centre = CGPoint(x: position.x + size.width / 2, y: position.y + size.height / 2)
    guard let front = topWindowAt(centre), front.pid == app.processIdentifier else { return false }
    return abs(front.bounds.minX - position.x) <= 2
        && abs(front.bounds.minY - position.y) <= 2
        && abs(front.bounds.width - size.width) <= 2
        && abs(front.bounds.height - size.height) <= 2
}

func appElement(_ app: NSRunningApplication) -> AXUIElement {
    AXUIElementCreateApplication(app.processIdentifier)
}

/// Bring the target to the front and prove the window server agrees. Two
/// processes can share one bundle id, so activation alone is not proof; with
/// two windows of one process, the pid alone is not proof either.
@discardableResult
func ensureFrontmost(_ app: NSRunningApplication) -> Bool {
    let element = appElement(app)
    let options: NSApplication.ActivationOptions = [.activateAllWindows, .activateIgnoringOtherApps]
    for _ in 0..<40 {
        // Raise the window itself first: another process can share this bundle
        // id, and `activate` alone may leave both windows where they were.
        if let window = targetWindow(app) {
            AXUIElementPerformAction(window, kAXRaiseAction as CFString)
        }
        NSRunningApplication(processIdentifier: app.processIdentifier)?.activate(options: options)
        AXUIElementSetAttributeValue(element, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
        if targetIsFrontmost(app) {
            usleep(150_000)
            return true
        }
        usleep(150_000)
    }
    return targetIsFrontmost(app)
}

func refuseForeignWindow(_ app: NSRunningApplication) -> Never {
    let front = frontmostWindow()
    let owner = front.map { String($0.pid) } ?? "none"
    FileHandle.standardError.write(
        Data("frontmost window belongs to pid \(owner), not \(app.processIdentifier); refused\n".utf8)
    )
    exit(4)
}

/// The target window, or exit 2. A caller that named a window gets an error
/// instead of a silent fallback onto the main window.
func requireTargetWindow(_ app: NSRunningApplication) -> AXUIElement {
    guard let window = targetWindow(app) else {
        let needle = ProcessInfo.processInfo.environment["TRANSLY_VERIFY_WINDOW"] ?? ""
        FileHandle.standardError.write(
            Data("no window of pid \(app.processIdentifier) matches \"\(needle)\"\n".utf8))
        exit(2)
    }
    return window
}

/// The process that owns the topmost on-screen window at this point, or -1.
/// CGWindowList is front-to-back, so the first hit is the window that will
/// receive a click there.
func ownerAt(_ point: CGPoint) -> pid_t {
    let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
    let list = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] ?? []
    for entry in list {
        guard (entry[kCGWindowAlpha as String] as? Double ?? 1) > 0.01,
              let raw = entry[kCGWindowBounds as String] as? [String: CGFloat] else { continue }
        let rect = CGRect(
            x: raw["X"] ?? 0,
            y: raw["Y"] ?? 0,
            width: raw["Width"] ?? 0,
            height: raw["Height"] ?? 0
        )
        if rect.contains(point) {
            return entry[kCGWindowOwnerPID as String] as? pid_t ?? -1
        }
    }
    return -1
}

/// Refuse a click that some other process's window would receive. Two Transly
/// instances (and their floating panels) can overlap, and the frontmost-window
/// guard above only proves one window of ours is in front; the point can still
/// be covered by someone else's.
func ensurePointIsOurs(_ point: CGPoint, _ pid: pid_t) {
    let owner = ownerAt(point)
    if owner != pid {
        FileHandle.standardError.write(
            Data("pid \(owner) owns the window at \(Int(point.x)),\(Int(point.y)); refused (another app or Transly instance covers it)\n".utf8))
        exit(4)
    }
}

func moveMouse(_ point: CGPoint) {
    guard let source = CGEventSource(stateID: .hidSystemState),
          let move = CGEvent(mouseEventSource: source, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left) else { return }
    move.post(tap: .cghidEventTap)
    usleep(80_000)
}

/// Drag the left button from one screen point to another.
///
/// Deliberately not ownership-guarded: the drag source is usually another app
/// (the browser holding the image). The caller must make that source frontmost
/// and leave the end point over the target window's drop area.
func dragMouse(from start: CGPoint, to end: CGPoint) {
    guard let source = CGEventSource(stateID: .hidSystemState) else { return }
    func post(_ type: CGEventType, _ point: CGPoint) {
        if let event = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: point, mouseButton: .left) {
            event.post(tap: .cghidEventTap)
        }
    }
    post(.mouseMoved, start)
    usleep(250_000)
    post(.leftMouseDown, start)
    usleep(250_000)
    for step in 1...40 {
        let ratio = CGFloat(step) / 40
        let point = CGPoint(
            x: start.x + (end.x - start.x) * ratio,
            y: start.y + (end.y - start.y) * ratio
        )
        post(.leftMouseDragged, point)
        usleep(20_000)
    }
    usleep(150_000)
    post(.leftMouseUp, end)
}

func click(_ point: CGPoint) {
    moveMouse(point)
    guard let source = CGEventSource(stateID: .hidSystemState) else { return }
    for type in [CGEventType.leftMouseDown, CGEventType.leftMouseUp] {
        if let event = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: point, mouseButton: .left) {
            event.post(tap: .cghidEventTap)
        }
        usleep(60_000)
    }
}

/// Post one continuous trackpad scroll with an explicit gesture phase.
///
/// `phase`/`momentum` use AppKit's NSEventPhase bits: began 1, stationary 2,
/// changed 4, ended 8, cancelled 16, mayBegin 32, none 0. A real trackpad
/// swipe is began -> changed... -> ended; holding sends no ended, which is
/// exactly the case a delete must wait for.
func postScroll(dx: Int32, phase: Int64, momentum: Int64) {
    guard let source = CGEventSource(stateID: .hidSystemState),
          let event = CGEvent(
            scrollWheelEvent2Source: source,
            units: .pixel,
            wheelCount: 2,
            wheel1: 0,
            wheel2: dx,
            wheel3: 0
          ) else { return }
    event.setIntegerValueField(.scrollWheelEventIsContinuous, value: 1)
    event.setIntegerValueField(.scrollWheelEventScrollPhase, value: phase)
    event.setIntegerValueField(.scrollWheelEventMomentumPhase, value: momentum)
    event.setIntegerValueField(.scrollWheelEventScrollCount, value: 1)
    event.post(tap: .cghidEventTap)
    usleep(30_000)
}

func typeUnicode(_ text: String) {
    guard let source = CGEventSource(stateID: .hidSystemState) else { return }
    for chunk in stride(from: 0, to: text.count, by: 20) {
        let start = text.index(text.startIndex, offsetBy: chunk)
        let end = text.index(start, offsetBy: min(20, text.count - chunk))
        let piece = Array(String(text[start..<end]).utf16)
        guard let down = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: true) else {
            continue
        }
        down.keyboardSetUnicodeString(stringLength: piece.count, unicodeString: piece)
        down.post(tap: .cghidEventTap)
        guard let up = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: false) else {
            continue
        }
        up.keyboardSetUnicodeString(stringLength: piece.count, unicodeString: piece)
        up.post(tap: .cghidEventTap)
        usleep(30_000)
    }
}

func selectAll() {
    guard let source = CGEventSource(stateID: .hidSystemState) else { return }
    if let down = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: true) {
        down.flags = .maskCommand
        down.post(tap: .cghidEventTap)
    }
    usleep(60_000)
    if let up = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: false) {
        up.flags = .maskCommand
        up.post(tap: .cghidEventTap)
    }
    usleep(120_000)
}

/// WKWebView filters CGEvent Unicode typing, so the real user path is paste.
/// System Events is the proven key path for a WKWebView text control.
func pasteText(_ text: String) {
    let pasteboard = NSPasteboard.general
    pasteboard.clearContents()
    pasteboard.setString(text, forType: .string)
    for key in ["a", "v"] {
        let task = Process()
        task.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
        task.arguments = [
            "-e",
            "tell application \"System Events\" to keystroke \"\(key)\" using command down",
        ]
        try? task.run()
        task.waitUntilExit()
        usleep(220_000)
    }
    usleep(180_000)
}

/// Find the text field a person would type into and focus it.
func focusField(_ app: NSRunningApplication, _ needle: String) -> Found? {
    let field = elements(app).first {
        matches($0, needle) && ($0.role == "AXTextField" || $0.role == "AXTextArea" || $0.role == "AXComboBox")
    }
    guard let field else { return nil }
    AXUIElementSetAttributeValue(field.element, kAXFocusedAttribute as CFString, kCFBooleanTrue)
    return field
}

let arguments = CommandLine.arguments
guard arguments.count >= 2 else {
    FileHandle.standardError.write(Data("usage: ax-driver <command> [args]\n".utf8))
    exit(64)
}
guard let pidText = ProcessInfo.processInfo.environment["TRANSLY_VERIFY_PID"],
      let pid = pid_t(pidText) else {
    FileHandle.standardError.write(Data("TRANSLY_VERIFY_PID is not set\n".utf8))
    exit(64)
}
guard let app = NSRunningApplication(processIdentifier: pid) else {
    FileHandle.standardError.write(Data("pid \(pid) is not running\n".utf8))
    exit(2)
}
if let expected = ProcessInfo.processInfo.environment["TRANSLY_VERIFY_APP"] {
    let actual = app.executableURL?.resolvingSymlinksInPath().path ?? ""
    let want = URL(fileURLWithPath: expected).resolvingSymlinksInPath().path
    if actual != want {
        FileHandle.standardError.write(
            Data("pid \(pid) runs \(actual), expected \(want); refused\n".utf8))
        exit(2)
    }
}
guard AXIsProcessTrusted() else {
    FileHandle.standardError.write(Data("accessibility permission is not granted\n".utf8))
    exit(3)
}
let need = arguments[1]
// Reads do not need the frontmost window; actions do. Keeping reads unguarded
// lets a second instance stay in front while evidence is captured, and still
// refuses to type or click into it.
let ACTION_COMMANDS: Set<String> = ["click", "clickat", "hover", "type-into", "focus", "selectall", "scroll"]
if ACTION_COMMANDS.contains(need) {
    guard ensureFrontmost(app) else { refuseForeignWindow(app) }
}

switch need {
case "frontmost":
    let front = frontmostWindow()
    let owner = front.map { String($0.pid) } ?? "none"
    print("pid=\(owner) ours=\(owner == String(pid))")
case "path":
    print(app.executableURL?.path ?? "unknown")
case "window":
    let window = requireTargetWindow(app)
    let number = cgWindowNumber(app, window)
    let (position, size) = frame(window)
    print("\(number) \(Int(position.x)) \(Int(position.y)) \(Int(size.width)) \(Int(size.height))")
case "windows":
    for window in appWindows(app) {
        let (position, size) = frame(window)
        let number = cgWindowNumber(app, window)
        print("\(windowTitle(window)) | \(Int(position.x)),\(Int(position.y)) | \(Int(size.width))x\(Int(size.height)) | \(number)")
    }
case "move":
    guard arguments.count >= 4, let x = Double(arguments[2]), let y = Double(arguments[3]) else { exit(64) }
    let window = requireTargetWindow(app)
    var point = CGPoint(x: x, y: y)
    guard let value = AXValueCreate(.cgPoint, &point) else { exit(2) }
    let status = AXUIElementSetAttributeValue(window, kAXPositionAttribute as CFString, value)
    if status != .success {
        FileHandle.standardError.write(Data("window move rejected with \(status.rawValue)\n".utf8))
        exit(2)
    }
    print("moved to \(Int(x)),\(Int(y))")
case "dump":
    for found in elements(app) where !found.title.isEmpty || !found.value.isEmpty {
        print("\(found.role) | \(found.title) | \(found.description) | \(found.placeholder) | \(found.value.prefix(160))")
    }
case "texts":
    for found in elements(app) where found.role == "AXStaticText" {
        if !found.value.isEmpty { print(found.value) }
    }
case "buttons":
    for found in elements(app) where found.role == "AXButton" || found.role == "AXLink" {
        print("\(found.role) | \(found.title) | \(found.description) | \(found.value)")
    }
case "rect":
    guard arguments.count >= 3 else { exit(64) }
    let needle = arguments[2]
    for hit in elements(app).filter({ matches($0, needle) }) {
        let (position, size) = frame(hit.element)
        print("\(hit.role) pos=\(Int(position.x)),\(Int(position.y)) size=\(Int(size.width))x\(Int(size.height)) value=\(hit.value)")
    }
case "click":
    guard arguments.count >= 3 else { exit(64) }
    let needle = arguments[2]
    // A placeholder that carries the button label must not outrank the button.
    let candidates = elements(app)
        .filter { matches($0, needle) && INTERACTIVE.contains($0.role) }
        .enumerated()
        .sorted { rank($0.element.title, needle) < rank($1.element.title, needle) }
        .map { $0.element }
    guard let first = candidates.first else {
        FileHandle.standardError.write(Data("no pressable element contains \(needle)\n".utf8))
        exit(2)
    }
    let (position, size) = frame(first.element)
    let point = CGPoint(x: position.x + size.width / 2, y: position.y + size.height / 2)
    // A control can sit below the window's visible area (a tall panel in a fixed
    // window). Its AX frame is still reported, so a click at those coordinates
    // would hit whatever is behind the window. Refuse instead of mis-clicking.
    if let window = targetWindow(app) {
        let (origin, extent) = frame(window)
        let inside = point.x >= origin.x && point.x <= origin.x + extent.width
            && point.y >= origin.y && point.y <= origin.y + extent.height
        if !inside {
            FileHandle.standardError.write(
                Data("\"\(needle)\" is at \(Int(point.x)),\(Int(point.y)), outside the window \(Int(origin.x)),\(Int(origin.y)) \(Int(extent.width))x\(Int(extent.height)); scroll it into view first\n".utf8))
            exit(5)
        }
    }
    ensurePointIsOurs(point, pid)
    click(point)
case "clickat":
    guard arguments.count >= 4, let x = Double(arguments[2]), let y = Double(arguments[3]) else { exit(64) }
    ensurePointIsOurs(CGPoint(x: x, y: y), pid)
    click(CGPoint(x: x, y: y))
case "hover":
    guard arguments.count >= 4, let x = Double(arguments[2]), let y = Double(arguments[3]) else { exit(64) }
    moveMouse(CGPoint(x: x, y: y))
case "drag":
    guard arguments.count >= 6,
          let x1 = Double(arguments[2]), let y1 = Double(arguments[3]),
          let x2 = Double(arguments[4]), let y2 = Double(arguments[5]) else { exit(64) }
    dragMouse(from: CGPoint(x: x1, y: y1), to: CGPoint(x: x2, y: y2))
case "focus":
    guard arguments.count >= 3 else { exit(64) }
    let needle = arguments[2]
    guard let hit = interactive(app, needle) else { exit(2) }
    AXUIElementSetAttributeValue(hit.element, kAXFocusedAttribute as CFString, kCFBooleanTrue)
case "type-into":
    guard arguments.count >= 4 else { exit(64) }
    guard let field = focusField(app, arguments[2]) else {
        FileHandle.standardError.write(Data("no text field matches \(arguments[2])\n".utf8))
        exit(2)
    }
    let (position, size) = frame(field.element)
    click(CGPoint(x: position.x + size.width / 2, y: position.y + size.height / 2))
    usleep(150_000)
    selectAll()
    pasteText(arguments[3])
case "selectall":
    selectAll()
case "raise":
    if !ensureFrontmost(app) { refuseForeignWindow(app) }
    print("raised pid=\(pid)")
case "scroll":
    guard arguments.count >= 5,
          let dx = Int32(arguments[2]),
          let phase = Int64(arguments[3]),
          let momentum = Int64(arguments[4]) else { exit(64) }
    postScroll(dx: dx, phase: phase, momentum: momentum)
    print("scroll dx=\(dx) phase=\(phase) momentum=\(momentum)")
case "value":
    guard arguments.count >= 3 else { exit(64) }
    guard let hit = interactive(app, arguments[2]) else { exit(2) }
    print(hit.value)
default:
    FileHandle.standardError.write(Data("unknown command \(need)\n".utf8))
    exit(64)
}
