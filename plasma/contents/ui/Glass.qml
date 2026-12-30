import QtQuick
import org.kde.kirigami as Kirigami

Rectangle {
    id: glass
    property color tint: Kirigami.Theme.backgroundColor
    property bool lit: false
    color: Qt.alpha(tint, lit ? 0.17 : 0.38)
    border.color: Qt.alpha(Kirigami.Theme.textColor, 0.12)
    Rectangle {
        anchors.fill: parent
        radius: glass.radius
        gradient: Gradient {
            GradientStop { position: 0; color: Qt.rgba(1, 1, 1, glass.lit ? 0.22 : 0.085) }
            GradientStop { position: 0.46; color: Qt.rgba(1, 1, 1, 0.015) }
            GradientStop { position: 0.85; color: Qt.rgba(0, 0, 0, 0.045) }
            GradientStop { position: 1; color: Qt.rgba(1, 1, 1, 0.045) }
        }
        border.color: Qt.rgba(1, 1, 1, glass.lit ? 0.48 : 0.15)
    }
}
