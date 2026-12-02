import SwiftUI

/// The Android testbed's `l10n` tab: a 150 pt label that German cuts, a brand name, and a string `de` and `ja`
/// leave in English, for `matrix` and `i18n` to find.
struct L10nScreen: View {
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Checkout").font(.title)
            Text(verbatim: "Acme Pay")
            Text("Save card")
                .lineLimit(1)
                .frame(width: 150, alignment: .leading)
                .accessibilityIdentifier("l10n.save")
            Button("Pay now") { Log.event("l10n", ["tap": "pay"]) }
            Button("Sign out") { Log.event("l10n", ["tap": "signout"]) }
        }
        .padding(16)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }
}
