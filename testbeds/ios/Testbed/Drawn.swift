import SwiftUI
import UIKit

/// One planted layout bug of each kind, and a few elements with nothing wrong, for `snapshot --layout`.
struct DrawnScreen: View {
    @State private var total = "Total 10 EUR"

    var body: some View {
        GeometryReader { screen in
            ZStack(alignment: .topLeading) {
                Color.white
                Text("Order summary").foregroundColor(.black).offset(x: 16, y: 8)
                planted("Pay now", width: 170).offset(x: 16, y: 48)
                planted("Cancel order", width: 170).offset(x: 110, y: 76)
                Text("Delivery estimate").foregroundColor(.black).offset(x: 16, y: 150)
                Text("Arrives Thursday").foregroundColor(.black).offset(x: 70, y: 158)
                planted("Continue to payment details", width: 150).offset(x: 16, y: 200)
                planted("Apply discount code", width: 220).offset(x: screen.size.width - 110, y: 260)
                Text("Offer ends tonight").foregroundColor(Color(white: 0.73)).offset(x: 16, y: 330)
                Total(label: total).frame(width: 220, height: 44).offset(x: 16, y: 370)
                Button {
                    total = "Total 99 EUR"
                    Log.event("drawn", ["tap": "update"])
                } label: {
                    Text("Update total").frame(width: 180, height: 48)
                }
                .offset(x: 16, y: 430)
                Text("Prices include tax").foregroundColor(Color(white: 0.27)).offset(x: 16, y: 500)
                planted("Save for later", width: 200).offset(x: 16, y: 540)
            }
        }
        .environment(\.colorScheme, .light)
    }

    private func planted(_ title: String, width: CGFloat) -> some View {
        Button {} label: {
            Text(title).lineLimit(1).foregroundColor(.black).frame(width: width, height: 48)
                .background(Color(white: 0.9))
        }
    }
}

/// Greys on white on both sides of WCAG AA, which asks 4.5:1 of normal text and 3:1 of large.
struct FaintScreen: View {
    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            // 3.4:1: too faint under 18pt, enough from 18pt, or from 14pt when bold.
            grey("Terms apply to every order", 0x8A, 17)
            grey("Free returns for a month", 0x8A, 13)
            grey("Summer sale ends today", 0x8A, 20)
            grey("Members only deal", 0x8A, 15, .bold)
            // 1.9:1 is too faint at any size; 4.5:1 is enough at any size.
            grey("Last order tonight", 0xBB, 24)
            grey("Ships within two days", 0x76, 14)
            Spacer()
        }
        .padding(16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.white)
        .environment(\.colorScheme, .light)
    }

    private func grey(_ text: String, _ level: Int, _ size: CGFloat, _ weight: Font.Weight = .regular) -> some View {
        let shade = Double(level) / 255
        return Text(text).font(.system(size: size, weight: weight))
            .foregroundColor(Color(.sRGB, red: shade, green: shade, blue: shade))
    }
}

/// Draws one text and answers accessibility with another once told to, so the two can be made to disagree.
private struct Total: UIViewRepresentable {
    let label: String

    final class Drawing: UIView {
        override func draw(_ rect: CGRect) {
            ("Total 10 EUR" as NSString).draw(
                at: .zero,
                withAttributes: [.font: UIFont.systemFont(ofSize: 28), .foregroundColor: UIColor.black])
        }
    }

    func makeUIView(context: Context) -> Drawing {
        let view = Drawing()
        view.backgroundColor = .white
        view.isAccessibilityElement = true
        view.accessibilityTraits = .staticText
        view.accessibilityLabel = label
        return view
    }

    func updateUIView(_ view: Drawing, context: Context) {
        view.accessibilityLabel = label
    }
}
