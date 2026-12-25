pragma ComponentBehavior: Bound

import QtQuick
import org.kde.plasma.core as PlasmaCore

PlasmaCore.Window {
    id: popup

    readonly property alias pinned: panel.pinned
    property int attachedEdge: 0
    property bool solid: false
    borders: (Qt.LeftEdge | Qt.TopEdge | Qt.RightEdge | Qt.BottomEdge) & ~attachedEdge
    backgroundHints: solid ? PlasmaCore.Window.SolidBackground : PlasmaCore.Window.StandardBackground

    title: panel.tr("CorePilot 电源管理", "CorePilot Power")
    flags: Qt.Tool | Qt.FramelessWindowHint | Qt.WindowStaysOnTopHint
    width: Math.ceil(panel.implicitWidth + leftPadding + rightPadding)
    height: Math.ceil(panel.implicitHeight + topPadding + bottomPadding)

    mainItem: PowerPanel {
        id: panel
        dataState: host.state
        Rectangle {
            z: -1
            anchors.fill: parent
            anchors.leftMargin: -Math.max(0, popup.leftPadding - 1)
            anchors.topMargin: -Math.max(0, popup.topPadding - 1)
            anchors.rightMargin: -Math.max(0, popup.rightPadding - 1)
            anchors.bottomMargin: -Math.max(0, popup.bottomPadding - 1)
            radius: 14
            color: panel.dark ? "#59242932" : "#70f8f9fc"
        }
        onCommand: (op, value) => {
            host.send(op, value)
            if (op === "close")
                popup.close()
        }
    }
}
