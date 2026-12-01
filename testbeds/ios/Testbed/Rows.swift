import SwiftUI

struct RowsScreen: View {
    var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                List {
                    Text("Gesture row")
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .contentShape(Rectangle())
                        .onTapGesture { Log.event("row_kind", ["kind": "gesture"]) }
                        .accessibilityIdentifier("rows.gesture")
                    Button("Button row") { Log.event("row_kind", ["kind": "button"]) }
                        .accessibilityIdentifier("rows.button")
                    NavigationLink("Link row") {
                        Text("Link target").onAppear { Log.event("row_kind", ["kind": "link"]) }
                    }
                    .accessibilityIdentifier("rows.link")
                    Text("Simultaneous row")
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .contentShape(Rectangle())
                        .simultaneousGesture(TapGesture().onEnded { Log.event("row_kind", ["kind": "simultaneous"]) })
                        .accessibilityIdentifier("rows.simultaneous")
                }
                ScrollView {
                    Text("Scroll row")
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding()
                        .contentShape(Rectangle())
                        .onTapGesture { Log.event("row_kind", ["kind": "scroll"]) }
                        .accessibilityIdentifier("rows.scroll")
                }
            }
        }
    }
}
