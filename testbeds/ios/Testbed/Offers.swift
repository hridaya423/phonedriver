import SwiftUI
import UIKit

/// Sheets that offer a purchase beside "Not now": below it, as the card that holds it, over its middle, and over all
/// of it. `tall` ones fill the sheet's large height, and `cover` ones are full-screen covers.
struct OffersScreen: View {
    private static let kinds = ["plain", "card", "clipped", "hidden", "tall", "tall-hidden", "cover"]
    @State private var shown: String?

    var body: some View {
        VStack(spacing: 16) {
            ForEach(Self.kinds, id: \.self) { kind in
                Button("Offer " + kind) { shown = kind }.accessibilityIdentifier("offers." + kind)
            }
        }
        .sheet(isPresented: presented(cover: false)) {
            offer.presentationDetents([shown?.hasPrefix("tall") == true ? .large : .medium])
        }
        .fullScreenCover(isPresented: presented(cover: true)) { offer }
    }

    private var offer: some View { Offer(kind: shown ?? "plain") { shown = nil } }

    private func presented(cover: Bool) -> Binding<Bool> {
        Binding(get: { shown.map { ($0 == "cover") == cover } ?? false }, set: { if !$0 { shown = nil } })
    }
}

private struct Offer: UIViewRepresentable {
    let kind: String
    let close: () -> Void

    func makeUIView(context: Context) -> UIView {
        let view = UIView()
        let width = UIScreen.main.bounds.width - 40
        func add(_ name: String, _ frame: CGRect, _ color: UIColor, then: @escaping () -> Void = {}) {
            let button = UIButton(type: .system, primaryAction: UIAction(title: name) { _ in
                Log.event("offer", ["kind": kind, "name": name])
                then()
            })
            button.frame = frame
            button.backgroundColor = color
            view.addSubview(button)
        }
        let price = "Subscribe · $9.99"
        let refuse = CGRect(x: 80, y: 150, width: width - 160, height: 50)
        switch kind.replacingOccurrences(of: "tall-", with: "") {
        case "card":
            add(price, CGRect(x: 20, y: 60, width: width - 40, height: 220), .systemOrange)
            add("Not now", refuse, .secondarySystemBackground, then: close)
        case "clipped":
            add("Not now", CGRect(x: 20, y: 100, width: width - 40, height: 150), .secondarySystemBackground, then: close)
            add(price, CGRect(x: 80, y: 145, width: width - 160, height: 60), .systemOrange)
        case "hidden":
            add("Not now", refuse, .secondarySystemBackground, then: close)
            add(price, CGRect(x: 20, y: 130, width: width - 40, height: 90), .systemOrange)
        default:
            add(price, CGRect(x: 20, y: 80, width: width - 40, height: 60), .systemOrange)
            add("Not now", refuse, .secondarySystemBackground, then: close)
        }
        return view
    }

    func updateUIView(_ view: UIView, context: Context) {}
}
