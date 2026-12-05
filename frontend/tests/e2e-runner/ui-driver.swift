// Synchronous accessibility driver for the installed Transly.app (T21 e2e).
//
// The launcher-document suite must operate the real window, never a mock
// WebView. Screen coordinates are fragile, so every action resolves an
// accessibility element by its label or value first; keystrokes go in as
// Unicode strings, which is also how a Japanese source line is entered without
// an IME.
//
//   ui-driver dump
//   ui-driver list-buttons
//   ui-driver press <label>            press an AXButton whose title/value contains <label>
//   ui-driver press-index <label> <n>  press the n-th match (0-based)
//   ui-driver focus-text               focus the first AXTextArea / AXTextField
//   ui-driver type <text>              focus the text area, then type <text>
//   ui-driver value <label>            print the AXValue of the first element whose
//                                      title/description contains <label>
//   ui-driver texts                    print every AXStaticText value, one per line
//   ui-driver set <placeholder> <text> set AXValue on the field whose placeholder or
//                                      label contains <placeholder>
//   ui-driver choose <label> <option>  set the AXValue of the popup button whose
//                                      label contains <label>
//
// Exit codes: 0 action done / 2 element not found / 3 accessibility unavailable.

import Cocoa
import ApplicationServices

let bundleId = "com.transly.app"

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
    let role = text(element, kAXRoleAttribute)
    hits.append(
        Found(
            element: element,
            role: role,
            title: text(element, kAXTitleAttribute),
            value: text(element, kAXValueAttribute),
            description: text(element, kAXDescriptionAttribute),
            placeholder: text(element, kAXPlaceholderValueAttribute)
        )
    )
    for child in children(element) { collect(child, depth: depth + 1, into: &hits) }
}

/// Make the app frontmost and wait until macOS agrees, so a synthesized click
/// lands in its window instead of the previous owner's.
func bringToFront(_ app: NSRunningApplication) {
    let element = AXUIElementCreateApplication(app.processIdentifier)
    for _ in 0..<20 {
        NSRunningApplication(processIdentifier: app.processIdentifier)?.activate(options: [])
        AXUIElementSetAttributeValue(element, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
        var frontmost: CFTypeRef?
        if AXUIElementCopyAttributeValue(element, kAXFrontmostAttribute as CFString, &frontmost) == .success,
           (frontmost as? Bool) == true {
            usleep(120_000)
            return
        }
        usleep(100_000)
    }
}

func application() -> NSRunningApplication? {
    NSRunningApplication.runningApplications(withBundleIdentifier: bundleId).first
}

func elements(_ app: NSRunningApplication) -> [Found] {
    var hits: [Found] = []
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
    "AXMenuItem", "AXComboBox", "AXRadioButton",
]

/// Prefer a real control over the static label that carries the same text.
func interactive(_ app: NSRunningApplication, _ needle: String) -> Found? {
    let all = elements(app).filter { matches($0, needle) }
    return all.first(where: { INTERACTIVE.contains($0.role) }) ?? all.first
}

/// 0 = exact title, 1 = title contains the needle, 2 = matched elsewhere.
func rank(_ title: String, _ needle: String) -> Int {
    if title == needle { return 0 }
    if title.contains(needle) { return 1 }
    return 2
}

func press(_ found: Found) -> Bool {
    if AXUIElementPerformAction(found.element, kAXPressAction as CFString) == .success {
        return true
    }
    // Web text nodes sometimes expose a press on the parent button only.
    if let parent = attribute(found.element, kAXParentAttribute) {
        let element = parent as! AXUIElement
        return AXUIElementPerformAction(element, kAXPressAction as CFString) == .success
    }
    return false
}

func focusText(_ app: NSRunningApplication) -> Bool {
    let candidates = elements(app).filter { $0.role == "AXTextArea" || $0.role == "AXTextField" }
    guard let first = candidates.first else { return false }
    AXUIElementSetAttributeValue(first.element, kAXFocusedAttribute as CFString, kCFBooleanTrue)
    NSRunningApplication(processIdentifier: app.processIdentifier)?.activate(options: [])
    return true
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

let arguments = CommandLine.arguments
guard arguments.count >= 2 else {
    FileHandle.standardError.write(Data("usage: ui-driver <command> [args]\n".utf8))
    exit(64)
}
guard let app = application() else {
    FileHandle.standardError.write(Data("Transly is not running\n".utf8))
    exit(2)
}
guard AXIsProcessTrusted() else {
    FileHandle.standardError.write(Data("accessibility permission is not granted\n".utf8))
    exit(3)
}

switch arguments[1] {
case "path":
    print(app.executableURL?.path ?? "unknown")
case "dump":
    for found in elements(app) where !found.title.isEmpty || !found.value.isEmpty {
        print("\(found.role) | \(found.title) | \(found.description) | \(found.placeholder) | \(found.value.prefix(120))")
    }
case "list-buttons":
    for found in elements(app) where found.role == "AXButton" || found.role == "AXLink" {
        print("\(found.role) | \(found.title) | \(found.description) | \(found.value)")
    }
case "press":
    guard arguments.count >= 3 else { exit(64) }
    let needle = arguments[2]
    // A placeholder ("粘贴要翻译的文本") contains the button label too, so rank
    // an exact/containing *title* above a value or placeholder hit.
    let candidates = elements(app)
        .filter { matches($0, needle) && INTERACTIVE.contains($0.role) }
        .enumerated()
        .sorted { rank($0.element.title, needle) < rank($1.element.title, needle) }
        .map { $0.element }
    guard !candidates.isEmpty else {
        FileHandle.standardError.write(Data("no pressable element contains \(needle)\n".utf8))
        exit(2)
    }
    // A WebKit button reports AXPress success without running its handler, so a
    // real click at the element's centre is the operation that matches a person.
    guard let first = candidates.first else { exit(2) }
    var position = CGPoint.zero
    var size = CGSize.zero
    if let posValue = attribute(first.element, kAXPositionAttribute) {
        AXValueGetValue(posValue as! AXValue, .cgPoint, &position)
    }
    if let sizeValue = attribute(first.element, kAXSizeAttribute) {
        AXValueGetValue(sizeValue as! AXValue, .cgSize, &size)
    }
    let point = CGPoint(x: position.x + size.width / 2, y: position.y + size.height / 2)
    bringToFront(app)
    guard let source = CGEventSource(stateID: .hidSystemState) else { exit(2) }
    // A click event carries its own location, but the window server hit-tests
    // against the current cursor, so move it onto the control first.
    if let move = CGEvent(mouseEventSource: source, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left) {
        move.post(tap: .cghidEventTap)
    }
    usleep(80_000)
    for type in [CGEventType.leftMouseDown, CGEventType.leftMouseUp] {
        if let event = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: point, mouseButton: .left) {
            event.post(tap: .cghidEventTap)
        }
        usleep(60_000)
    }
case "press-index":
    guard arguments.count >= 4, let index = Int(arguments[3]) else { exit(64) }
    let needle = arguments[2]
    let hits = elements(app).filter { matches($0, needle) && INTERACTIVE.contains($0.role) }
    guard index < hits.count, press(hits[index]) else {
        FileHandle.standardError.write(Data("index \(index) out of \(hits.count) for \(needle)\n".utf8))
        exit(2)
    }
case "focus-text":
    guard focusText(app) else { exit(2) }
case "type":
    guard arguments.count >= 3 else { exit(64) }
    guard focusText(app) else { exit(2) }
    usleep(200_000)
    typeUnicode(arguments[2])
case "value":
    guard arguments.count >= 3 else { exit(64) }
    let needle = arguments[2]
    guard let hit = interactive(app, needle) else { exit(2) }
    print(hit.value)
case "set":
    guard arguments.count >= 4 else { exit(64) }
    let needle = arguments[2]
    let newValue = arguments[3]
    let field = elements(app).first {
        matches($0, needle) && ($0.role == "AXTextField" || $0.role == "AXTextArea" || $0.role == "AXComboBox")
    }
    guard let field else {
        FileHandle.standardError.write(Data("no text field matches \(needle)\n".utf8))
        exit(2)
    }
    let status = AXUIElementSetAttributeValue(field.element, kAXValueAttribute as CFString, newValue as CFString)
    if status != .success {
        FileHandle.standardError.write(Data("AXValue rejected with \(status.rawValue)\n".utf8))
        exit(2)
    }
case "choose":
    guard arguments.count >= 4 else { exit(64) }
    let needle = arguments[2]
    let choice = arguments[3]
    guard let popup = elements(app).first(where: { matches($0, needle) && $0.role == "AXPopUpButton" }) else {
        FileHandle.standardError.write(Data("no popup matches \(needle)\n".utf8))
        exit(2)
    }
    let status = AXUIElementSetAttributeValue(popup.element, kAXValueAttribute as CFString, choice as CFString)
    if status != .success {
        FileHandle.standardError.write(Data("popup AXValue rejected with \(status.rawValue)\n".utf8))
        exit(2)
    }
case "type-into":
    guard arguments.count >= 4 else { exit(64) }
    let needle = arguments[2]
    let textValue = arguments[3]
    guard let field = elements(app).first(where: {
        matches($0, needle) && ($0.role == "AXTextField" || $0.role == "AXTextArea" || $0.role == "AXComboBox")
    }) else {
        FileHandle.standardError.write(Data("no text field matches \(needle)\n".utf8))
        exit(2)
    }
    AXUIElementSetAttributeValue(field.element, kAXFocusedAttribute as CFString, kCFBooleanTrue)
    NSRunningApplication(processIdentifier: app.processIdentifier)?.activate(options: [])
    usleep(250_000)
    if !field.value.isEmpty {
        // Clear the existing value before typing the new one.
        let source = CGEventSource(stateID: .hidSystemState)
        if let down = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: true),
           let up = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: false) {
            down.flags = .maskCommand
            down.post(tap: .cghidEventTap)
            up.flags = .maskCommand
            up.post(tap: .cghidEventTap)
            usleep(150_000)
        }
    }
    typeUnicode(textValue)
case "focus":
    guard arguments.count >= 3 else { exit(64) }
    let needle = arguments[2]
    guard let hit = interactive(app, needle) else {
        FileHandle.standardError.write(Data("nothing matches \(needle)\n".utf8))
        exit(2)
    }
    AXUIElementSetAttributeValue(hit.element, kAXFocusedAttribute as CFString, kCFBooleanTrue)
    NSRunningApplication(processIdentifier: app.processIdentifier)?.activate(options: [])
case "click":
    guard arguments.count >= 3 else { exit(64) }
    let needle = arguments[2]
    guard let hit = elements(app).first(where: { matches($0, needle) }) else {
        FileHandle.standardError.write(Data("nothing matches \(needle)\n".utf8))
        exit(2)
    }
    var position = CGPoint.zero
    var size = CGSize.zero
    if let posValue = attribute(hit.element, kAXPositionAttribute) {
        AXValueGetValue(posValue as! AXValue, .cgPoint, &position)
    }
    if let sizeValue = attribute(hit.element, kAXSizeAttribute) {
        AXValueGetValue(sizeValue as! AXValue, .cgSize, &size)
    }
    let point = CGPoint(x: position.x + size.width / 2, y: position.y + size.height / 2)
    bringToFront(app)
    guard let source = CGEventSource(stateID: .hidSystemState) else { exit(2) }
    for type in [CGEventType.leftMouseDown, CGEventType.leftMouseUp] {
        if let event = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: point, mouseButton: .left) {
            event.post(tap: .cghidEventTap)
        }
        usleep(60_000)
    }
case "rect":
    guard arguments.count >= 3 else { exit(64) }
    let needle = arguments[2]
    let all = elements(app).filter { matches($0, needle) }
    for hit in all {
        var position = CGPoint.zero
        var size = CGSize.zero
        if let posValue = attribute(hit.element, kAXPositionAttribute) {
            AXValueGetValue(posValue as! AXValue, .cgPoint, &position)
        }
        if let sizeValue = attribute(hit.element, kAXSizeAttribute) {
            AXValueGetValue(sizeValue as! AXValue, .cgSize, &size)
        }
        print("\(hit.role) pos=\(Int(position.x)),\(Int(position.y)) size=\(Int(size.width))x\(Int(size.height)) value=\(hit.value)")
    }
case "selectall":
    NSRunningApplication(processIdentifier: app.processIdentifier)?.activate(options: [])
    usleep(150_000)
    guard let source = CGEventSource(stateID: .hidSystemState) else { exit(2) }
    if let down = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: true) {
        down.flags = .maskCommand
        down.post(tap: .cghidEventTap)
    }
    usleep(60_000)
    if let up = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: false) {
        up.flags = .maskCommand
        up.post(tap: .cghidEventTap)
    }
case "clickat":
    guard arguments.count >= 4 else { exit(64) }
    let x = Double(arguments[2]) ?? 0
    let y = Double(arguments[3]) ?? 0
    NSRunningApplication(processIdentifier: app.processIdentifier)?.activate(options: [])
    usleep(150_000)
    guard let source = CGEventSource(stateID: .hidSystemState) else { exit(2) }
    let point = CGPoint(x: x, y: y)
    if let move = CGEvent(mouseEventSource: source, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left) {
        move.post(tap: .cghidEventTap)
    }
    usleep(80_000)
    for type in [CGEventType.leftMouseDown, CGEventType.leftMouseUp] {
        if let event = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: point, mouseButton: .left) {
            event.post(tap: .cghidEventTap)
        }
        usleep(80_000)
    }
case "scrollat":
    guard arguments.count >= 5 else { exit(64) }
    let x = Double(arguments[2]) ?? 0
    let y = Double(arguments[3]) ?? 0
    let lines = Int32(arguments[4]) ?? 4
    NSRunningApplication(processIdentifier: app.processIdentifier)?.activate(options: [])
    guard let source = CGEventSource(stateID: .hidSystemState) else { exit(2) }
    let point = CGPoint(x: x, y: y)
    if let move = CGEvent(mouseEventSource: source, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left) {
        move.post(tap: .cghidEventTap)
    }
    usleep(100_000)
    if let scroll = CGEvent(scrollWheelEvent2Source: source, units: .line, wheelCount: 1, wheel1: lines, wheel2: 0, wheel3: 0) {
        scroll.location = point
        scroll.post(tap: .cghidEventTap)
    }
case "keyseq":
    guard arguments.count >= 3 else { exit(64) }
    let names = arguments[2].split(separator: ",").map(String.init)
    let codes: [String: CGKeyCode] = [
        "return": 36, "tab": 48, "space": 49, "escape": 53,
        "down": 125, "up": 126, "left": 123, "right": 124,
    ]
    guard let source = CGEventSource(stateID: .hidSystemState) else { exit(2) }
    for name in names {
        guard let code = codes[name] else {
            FileHandle.standardError.write(Data("unknown key \(name)\n".utf8))
            exit(64)
        }
        if let down = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: true) {
            down.post(tap: .cghidEventTap)
        }
        usleep(40_000)
        if let up = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: false) {
            up.post(tap: .cghidEventTap)
        }
        usleep(80_000)
    }
case "texts":
    for found in elements(app) where found.role == "AXStaticText" {
        if !found.value.isEmpty { print(found.value) }
    }
default:
    FileHandle.standardError.write(Data("unknown command \(arguments[1])\n".utf8))
    exit(64)
}
