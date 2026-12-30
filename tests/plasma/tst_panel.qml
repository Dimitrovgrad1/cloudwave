import QtQuick
import QtQuick.Layouts
import QtTest
import org.kde.plasma.core as PlasmaCore
import "../../plasma/contents/ui"

Item {
    width: 160
    height: 160
    RowLayout {
        id: top
        width: 160
        PanelButton { id: horizontal; orientation: PlasmaCore.Types.Horizontal }
        Item { Layout.fillWidth: true }
    }
    ColumnLayout {
        id: side
        anchors.right: parent.right
        height: 160
        PanelButton { id: vertical; orientation: PlasmaCore.Types.Vertical }
        Item { Layout.fillHeight: true }
    }
    TestCase {
        name: "CloudWavePanel"
        when: windowShown
        SignalSpy { id: spy; signalName: "clicked" }

        function test_panel() {
            for (const size of [24, 36, 48, 64]) {
                top.height = side.width = size
                for (const button of [horizontal, vertical]) {
                    tryCompare(button, "width", size)
                    tryCompare(button, "height", size)
                    verify(button.contentItem.valid)
                    spy.target = button
                    spy.clear()
                    button.forceActiveFocus()
                    keyClick(Qt.Key_Return)
                    keyClick(Qt.Key_Space)
                    mouseClick(button)
                    compare(spy.count, 3)
                }
            }
        }
    }
}
