import SwiftUI
import UIKit

/// What `phonedriver perf` can see on iOS: a tap that holds 24 MB more, and a tap that holds nothing.
struct PerfScreen: View {
    @State private var held = 0
    @State private var moved = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Perf").font(.title)
            Button("Grow") {
                Held.grow(megabytes: 24)
                held += 24
                Log.event("perf", ["action": "grow", "held_mb": held])
            }
            Button("Smooth") {
                withAnimation(.linear(duration: 0.2)) { moved.toggle() }
                Log.event("perf", ["action": "smooth"])
            }
            Rectangle().fill(.blue).frame(width: 40, height: 40).offset(x: moved ? 120 : 0)
            Text("held \(held) MB")
            Spacer()
        }
        .padding(16)
    }
}

/// Blocks filled with random bytes, so that the system cannot compress them away.
private enum Held {
    private static var blocks: [UnsafeMutableRawPointer] = []

    static func grow(megabytes: Int) {
        let size = megabytes << 20
        let block = UnsafeMutableRawPointer.allocate(byteCount: size, alignment: 16384)
        arc4random_buf(block, size)
        blocks.append(block)
    }
}

/// What `phonedriver drain` can see on iOS: CPU time the app spends after it is sent home, under a background task.
struct DrainScreen: View {
    @State private var armed = false
    @State private var status = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Drain").font(.title)
            Button("Burn in background") {
                armed = true
                status = "armed"
                Log.event("burn", ["state": "armed"])
            }
            Text(status)
            Spacer()
        }
        .padding(16)
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.didEnterBackgroundNotification)) { _ in
            guard armed else { return }
            armed = false
            status = "burnt"
            burn(seconds: 4)
        }
    }

    private func burn(seconds: Double) {
        var task = UIBackgroundTaskIdentifier.invalid
        let end = {
            UIApplication.shared.endBackgroundTask(task)
            task = .invalid
        }
        task = UIApplication.shared.beginBackgroundTask(withName: "jobs:drain", expirationHandler: end)
        DispatchQueue.global(qos: .userInitiated).async {
            let began = threadSeconds()
            while threadSeconds() - began < seconds {}
            Log.event("burn", ["state": "done", "cpu_ms": Int((threadSeconds() - began) * 1000)])
            DispatchQueue.main.async(execute: end)
        }
    }
}

private func threadSeconds() -> Double {
    var time = timespec()
    clock_gettime(CLOCK_THREAD_CPUTIME_ID, &time)
    return Double(time.tv_sec) + Double(time.tv_nsec) / 1e9
}
