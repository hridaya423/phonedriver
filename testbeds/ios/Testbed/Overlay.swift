import SwiftUI
import UIKit

/// Buttons with others laid over them: "Chat" over the middle of the row "Order 12", and "Upgrade" over the whole of
/// "Save".
struct OverlayScreen: UIViewRepresentable {
    func makeUIView(context: Context) -> UIView {
        let view = UIView()
        let width = UIScreen.main.bounds.width
        func add(_ name: String, _ frame: CGRect, _ color: UIColor) {
            let button = UIButton(type: .system, primaryAction: UIAction(title: name) { _ in
                Log.event("overlay", ["name": name])
            })
            button.frame = frame
            button.backgroundColor = color
            button.accessibilityIdentifier = "overlay." + name
            view.addSubview(button)
        }
        for (i, name) in ["Order 11", "Order 12", "Order 13"].enumerated() {
            add(name, CGRect(x: 0, y: 40 + CGFloat(i) * 120, width: width, height: 100), .secondarySystemBackground)
        }
        add("Chat", CGRect(x: 100, y: 180, width: width - 200, height: 60), .systemYellow)
        add("Save", CGRect(x: 100, y: 440, width: width - 200, height: 50), .systemGreen)
        add("Upgrade", CGRect(x: 0, y: 425, width: width, height: 80), .systemOrange)
        return view
    }

    func updateUIView(_ view: UIView, context: Context) {}
}
