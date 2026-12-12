import ExpoModulesCore
import UIKit

/// Stage 4: Native iOS `UISheetPresentationController` host replacing JS bottom-sheet modals
/// with real UIKit detents, grabber, interactive swipe dismissal, and native keyboard avoidance.
public final class NativeSheetView: ExpoView, UISheetPresentationControllerDelegate {
  let onDismiss = EventDispatcher()

  private let contentContainer = UIView()
  private var presentedVC: UIViewController? = nil
  private var isOpen = false
  private var detents: [String] = ["medium", "large"]
  private var prefersGrabberVisible = true
  private var sheetTitle: String? = nil

  public required init(appContext: AppContext? = nil) {
    super.init(appContext: appContext)
    isHidden = true
    backgroundColor = .clear
    contentContainer.backgroundColor = .systemBackground
  }

  public override func mountChildComponentView(_ childComponentView: UIView, index: Int) {
    let idx = max(0, min(index, contentContainer.subviews.count))
    contentContainer.insertSubview(childComponentView, at: idx)
  }

  public override func unmountChildComponentView(_ childComponentView: UIView, index: Int) {
    childComponentView.removeFromSuperview()
  }

  func setOpen(_ next: Bool) {
    guard next != isOpen else { return }
    isOpen = next
    if next {
      presentSheet()
    } else {
      dismissSheet(notifyJs: false)
    }
  }

  func setDetents(_ values: [String]) {
    detents = values.isEmpty ? ["medium", "large"] : values
    applySheetConfig()
  }

  func setPrefersGrabberVisible(_ visible: Bool) {
    prefersGrabberVisible = visible
    applySheetConfig()
  }

  func setSheetTitle(_ title: String?) {
    sheetTitle = title
    presentedVC?.title = title
  }

  private func presentSheet() {
    guard presentedVC == nil, let presenter = nearestViewController() else { return }
    let vc = SheetContentController(container: contentContainer)
    vc.title = sheetTitle
    vc.modalPresentationStyle = .pageSheet
    if let sheet = vc.sheetPresentationController {
      sheet.delegate = self
      sheet.prefersGrabberVisible = prefersGrabberVisible
      sheet.prefersScrollingExpandsWhenScrolledToEdge = true
      sheet.detents = resolvedDetents()
    }
    presentedVC = vc
    presenter.present(vc, animated: true, completion: nil)
  }

  private func dismissSheet(notifyJs: Bool) {
    guard let vc = presentedVC else { return }
    presentedVC = nil
    vc.dismiss(animated: true) { [weak self] in
      if notifyJs {
        self?.onDismiss([:])
      }
    }
  }

  private func applySheetConfig() {
    guard let sheet = presentedVC?.sheetPresentationController else { return }
    sheet.prefersGrabberVisible = prefersGrabberVisible
    sheet.detents = resolvedDetents()
  }

  private func resolvedDetents() -> [UISheetPresentationController.Detent] {
    var out: [UISheetPresentationController.Detent] = []
    for raw in detents {
      switch raw.lowercased() {
      case "medium":
        out.append(.medium())
      case "large":
        out.append(.large())
      default:
        break
      }
    }
    return out.isEmpty ? [.medium(), .large()] : out
  }

  public func presentationControllerDidDismiss(_ presentationController: UIPresentationController) {
    presentedVC = nil
    isOpen = false
    onDismiss([:])
  }

  private func nearestViewController() -> UIViewController? {
    var responder: UIResponder? = self
    while let current = responder {
      if let vc = current as? UIViewController {
        var top = vc
        while let presented = top.presentedViewController {
          top = presented
        }
        return top
      }
      responder = current.next
    }
    return nil
  }
}

private final class SheetContentController: UIViewController {
  private let container: UIView

  init(container: UIView) {
    self.container = container
    super.init(nibName: nil, bundle: nil)
  }

  @available(*, unavailable)
  required init?(coder: NSCoder) {
    fatalError("init(coder:) has not been implemented")
  }

  override func viewDidLoad() {
    super.viewDidLoad()
    view.backgroundColor = .systemBackground
    container.frame = view.bounds
    container.autoresizingMask = [.flexibleWidth, .flexibleHeight]
    view.addSubview(container)
  }
}
