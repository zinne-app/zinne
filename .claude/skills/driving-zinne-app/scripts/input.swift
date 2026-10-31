// Mouse input GPUI accepts (System Events clicks never reach it), and pixel
// sampling for contrast checks. Built by launch.sh into target/zinne-drive/.
//
//   input click|rclick|move X Y        screen points
//   input darkest PNG X0 X1 Y0 Y1      darkest pixel in an image box (pixels)
import AppKit
import CoreGraphics

let a = CommandLine.arguments
func fail(_ m: String) -> Never { FileHandle.standardError.write((m + "\n").data(using: .utf8)!); exit(2) }

func post(_ type: CGEventType, _ p: CGPoint, _ button: CGMouseButton) {
    let src = CGEventSource(stateID: .hidSystemState)
    CGEvent(mouseEventSource: src, mouseType: type, mouseCursorPosition: p, mouseButton: button)!
        .post(tap: .cghidEventTap)
}

guard a.count >= 2 else { fail("usage: input click|rclick|move X Y | darkest PNG X0 X1 Y0 Y1") }
switch a[1] {
case "click", "rclick", "move":
    guard a.count == 4, let x = Double(a[2]), let y = Double(a[3]) else { fail("usage: input \(a[1]) X Y") }
    let p = CGPoint(x: x, y: y)
    post(.mouseMoved, p, .left)
    if a[1] == "move" { break }
    usleep(100_000)
    let right = a[1] == "rclick"
    post(right ? .rightMouseDown : .leftMouseDown, p, right ? .right : .left)
    usleep(50_000)
    post(right ? .rightMouseUp : .leftMouseUp, p, right ? .right : .left)
case "darkest":
    guard a.count == 7, let img = NSImage(contentsOfFile: a[2]),
          let rep = NSBitmapImageRep(data: img.tiffRepresentation!),
          let x0 = Int(a[3]), let x1 = Int(a[4]), let y0 = Int(a[5]), let y1 = Int(a[6])
    else { fail("usage: input darkest PNG X0 X1 Y0 Y1") }
    var best = (Double.infinity, "")
    for x in x0..<x1 { for y in y0..<y1 {
        guard let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) else { continue }
        let s = Double(c.redComponent + c.greenComponent + c.blueComponent)
        if s < best.0 {
            best = (s, String(format: "#%02x%02x%02x", Int(c.redComponent * 255),
                              Int(c.greenComponent * 255), Int(c.blueComponent * 255)))
        }
    } }
    print(best.1)
default:
    fail("unknown command \(a[1])")
}
