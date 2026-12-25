// Whether a program shows a window on a Mac: swift window.swift <process>. An error message
// is a window too, but never as wide as the smallest one of RuneDesk.
import CoreGraphics
import Foundation

let process = Int(CommandLine.arguments[1])!
let smallest = 720.0

let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]]
let isThere = (windows ?? []).contains { window in
    let bounds = window[kCGWindowBounds as String] as? [String: Double]
    return window[kCGWindowOwnerPID as String] as? Int == process
        && (bounds?["Width"] ?? 0) >= smallest
}
exit(isThere ? 0 : 1)
