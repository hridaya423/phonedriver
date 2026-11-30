import SwiftUI

/// A sheet that comes up a while after its button is tapped, as a React Native sheet does after its JS round trip:
/// the system's `.sheet` and a panel that slides up from the bottom, each after 0 to 1000 ms, and the sheet from a control
/// that draws no press. `Nothing` and `Quiet nothing` change nothing.
struct SheetsScreen: View {
    @State private var sheet = false
    @State private var panel = false

    var body: some View {
        ZStack(alignment: .bottom) {
            VStack(spacing: 16) {
                ForEach([0, 300, 600, 1000], id: \.self) { ms in
                    Button("Sheet \(String(ms))") { later(ms, "sheet") { sheet = true } }
                        .accessibilityIdentifier("sheets.sheet\(ms)")
                }
                ForEach([300, 600, 1000], id: \.self) { ms in
                    Button("Panel \(String(ms))") {
                        later(ms, "panel") { withAnimation(.easeOut(duration: 0.35)) { panel = true } }
                    }
                    .accessibilityIdentifier("sheets.panel\(ms)")
                }
                Button("Nothing") { Log.event("tap", ["id": "nothing"]) }
                    .accessibilityIdentifier("sheets.nothing")
                ForEach([300, 600, 1000], id: \.self) { ms in
                    quiet("Quiet \(String(ms))") { later(ms, "quiet") { sheet = true } }
                        .accessibilityIdentifier("sheets.quiet\(ms)")
                }
                quiet("Quiet nothing") { Log.event("tap", ["id": "quiet_nothing"]) }
                    .accessibilityIdentifier("sheets.quiet_nothing")
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            if panel {
                VStack(spacing: 16) {
                    Text("Delayed panel")
                    Button("Close panel") { withAnimation { panel = false } }
                        .accessibilityIdentifier("sheets.close_panel")
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 48)
                .background(Color(.secondarySystemBackground))
                .transition(.move(edge: .bottom))
            }
        }
        .sheet(isPresented: $sheet) {
            VStack(spacing: 24) {
                Text("Delayed sheet")
                Button("Close sheet") { sheet = false }.accessibilityIdentifier("sheets.close_sheet")
            }
            .presentationDetents([.medium])
        }
    }

    /// A control that draws nothing when pressed, as a React Native `Pressable` without feedback.
    private func quiet(_ title: String, _ action: @escaping () -> Void) -> some View {
        Text(title)
            .foregroundStyle(Color.accentColor)
            .padding(.vertical, 4)
            .contentShape(Rectangle())
            .onTapGesture(perform: action)
            .accessibilityAddTraits(.isButton)
    }

    private func later(_ ms: Int, _ kind: String, _ show: @escaping () -> Void) {
        Log.event("tap", ["id": "\(kind)\(ms)"])
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(ms)) {
            Log.event("shown", ["kind": kind, "delay_ms": ms])
            show()
        }
    }
}
