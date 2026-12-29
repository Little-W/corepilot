pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import QtQuick.Shapes
import org.kde.kirigami as Kirigami
import org.kde.plasma.components as PlasmaComponents3

Item {
    id: panel

    implicitWidth: 380
    implicitHeight: Math.min(Screen.height > 0 ? Screen.height - 80 : 640,
                             Math.max(548, Math.ceil(layout.implicitHeight + 24)))

    required property var dataState
    property bool pinned: false
    signal command(string op, string value)

    readonly property string blocked: dataState.blocked || ""
    readonly property string notice: dataState.message || blocked
    readonly property var profiles: dataState.profiles || []
    readonly property var customProfiles: dataState.customProfiles || []
    readonly property bool working: !!dataState.working
    readonly property bool pending: !!dataState.pending
    readonly property bool temporary: !!dataState.temporary
    readonly property bool unlimited: !!dataState.unlimited
    readonly property bool recovery: !!dataState.recovery
    readonly property int remaining: Math.max(0, dataState.seconds || 0)
    readonly property bool canModify: !working && !blocked
    readonly property bool canAdjustFans: canModify && !recovery && (!pending || temporary)
    readonly property bool showFanActions: !recovery && (!pending || temporary)
    readonly property int cpuReading: typeof dataState.cpu === "number" ? dataState.cpu : -1
    readonly property int gpuReading: typeof dataState.gpu === "number" ? dataState.gpu : -1
    readonly property bool hasAdjustableFan: cpuReading >= 0 || gpuReading >= 0
    readonly property bool cpuChanged: cpuReading >= 0 && draft.cpu >= 0 && draft.cpu !== cpuReading
    readonly property bool gpuChanged: gpuReading >= 0 && draft.gpu >= 0 && draft.gpu !== gpuReading
    readonly property int activeFanDuration: temporary && !unlimited ? dataState.fanDuration || 0 : 0
    readonly property int selectedFanDuration: draft.seconds >= 0 ? draft.seconds : activeFanDuration
    readonly property bool durationChanged: temporary && hasAdjustableFan && draft.seconds >= 0
        && draft.seconds !== activeFanDuration
    readonly property bool dirty: cpuChanged || gpuChanged || durationChanged

    QtObject {
        id: draft
        property int cpu: -1
        property int gpu: -1
        property int seconds: -1
        property int sent: -1
    }

    onCpuReadingChanged: draft.cpu = -1
    onGpuReadingChanged: draft.gpu = -1
    onTemporaryChanged: draft.seconds = -1
    onActiveFanDurationChanged: {
        if (draft.seconds === activeFanDuration)
            draft.seconds = -1
    }
    onDirtyChanged: command("edit", dirty ? "1" : "0")
    onDataStateChanged: {
        if (draft.sent >= 0 && !dataState.working && dataState.fanSequence !== draft.sent)
            discardDraft()
        else if (draft.sent < 0 && dataState.blocked)
            discardDraft()
    }
    onVisibleChanged: {
        if (!visible)
            discardDraft()
    }

    function tr(zh: string, en: string): string {
        return dataState.language === "en" ? en : zh
    }

    function profileLabel(name: string): string {
        const labels = dataState.profileLabels
        return dataState.language === "en" && labels && profiles.includes(name)
            ? labels[name] || name : name
    }

    function discardDraft() {
        draft.sent = -1
        draft.cpu = -1
        draft.gpu = -1
        draft.seconds = -1
    }

    function applyFans() {
        if (!visible || !canAdjustFans || !dirty || draft.sent >= 0)
            return
        const values = { seconds: selectedFanDuration }
        if (cpuChanged)
            values.cpu = draft.cpu
        if (gpuChanged)
            values.gpu = draft.gpu
        if (durationChanged && !cpuChanged && !gpuChanged) {
            if (cpuReading >= 0)
                values.cpu = cpuReading
            else
                values.gpu = gpuReading
        }
        draft.sent = dataState.fanSequence || 0
        command("fans", JSON.stringify(values))
    }

    function selectProfile(name) {
        if (!visible || !canModify || pending)
            return
        discardDraft()
        command("profile", name)
    }

    function closePanel() {
        discardDraft()
        command("close", "")
    }

    readonly property bool dark: Kirigami.Theme.backgroundColor.hslLightness < 0.5
    readonly property color ink: Kirigami.Theme.textColor
    readonly property color secondary: Qt.alpha(ink, dark ? 0.80 : 0.72)
    readonly property color blue: dark ? "#8cbdff" : "#0064cf"
    readonly property color accent: dark ? "#74aeff" : "#3584ff"
    readonly property color surface: dark ? "#96474853" : "#bbfcfdff"
    readonly property color track: Qt.alpha(ink, dark ? 0.22 : 0.15)

    function profileStyle(name: string): var {
        switch (name) {
        case "性能优先":
            return { glyph: "speed", tint: dark ? "#ffac6b" : "#ce6000" }
        case "安静节能":
            return { glyph: "leaf", tint: dark ? "#71dc9c" : "#168645" }
        case "电池续航":
            return { glyph: "battery", tint: dark ? "#64d6e5" : "#008b9d" }
        default:
            return { glyph: "balance", tint: blue }
        }
    }

    Shortcut {
        sequences: [StandardKey.Cancel]
        enabled: panel.visible
        onActivated: panel.closePanel()
    }

    component PanelText: PlasmaComponents3.Label {
        renderType: Text.NativeRendering
        font.weight: Font.Normal
        textFormat: Text.PlainText
        elide: Text.ElideRight
    }

    component Caption: PanelText {
        font.pixelSize: Math.max(12, Kirigami.Theme.smallFont.pixelSize)
        color: panel.secondary
    }

    component Heading: PanelText {
        font.weight: Font.Medium
        color: panel.ink
    }

    component Glyph: Shape {
        id: mark
        required property string glyph
        required property color tint
        implicitWidth: 20
        implicitHeight: 20
        preferredRendererType: Shape.CurveRenderer
        antialiasing: true
        ShapePath {
            strokeWidth: 2
            strokeColor: mark.tint
            fillColor: mark.glyph === "grid" ? mark.tint : "transparent"
            capStyle: ShapePath.RoundCap
            joinStyle: ShapePath.RoundJoin
            PathSvg {
                path: {
                    switch (mark.glyph) {
                    case "speed":
                        return "M2 13 A8 8 0 0 1 18 13 M3 12 V13 M17 12 V13 M10 14 L13 9 M9 14 A1 1 0 1 0 11 14 A1 1 0 1 0 9 14"
                    case "balance":
                        return "M2 10 H18 M10 11 L7 17 H13 Z M2 5 L5 2 L8 5 L5 8 Z M12 5 A3 3 0 1 0 18 5 A3 3 0 1 0 12 5"
                    case "leaf":
                        return "M2 18 L13 7 M4 14 V11 Q4 3 12 3 H17 V9 Q17 16 10 16 H6 M9 11 V8"
                    case "grid":
                        return "M3 3 H8 V8 H3 Z M12 3 H17 V8 H12 Z M3 12 H8 V17 H3 Z M12 12 H17 V17 H12 Z"
                    case "check":
                        return "M4 10 L8 14 L16 6"
                    case "down":
                        return "M5 8 L10 13 L15 8"
                    default:
                        const battery = "M8 2 H12 M6 4 H14 Q16 4 16 6 V16 Q16 18 14 18 H6 Q4 18 4 16 V6 Q4 4 6 4 Z "
                        return battery + (mark.glyph === "power" ? "M11 7 L8 11 H12 L9 15" : "M8 10 H12 V14 H8 Z")
                    }
                }
            }
        }
    }

    component Badge: Rectangle {
        id: badge
        required property string glyph
        required property color tint
        property int size: 32
        implicitWidth: size
        implicitHeight: size
        radius: size * 0.32
        color: Qt.alpha(tint, panel.dark ? 0.18 : 0.12)
        Glyph {
            anchors.centerIn: parent
            glyph: badge.glyph
            tint: badge.tint
            scale: badge.size === 32 ? 0.92 : 1.12
        }
    }

    component PanelToolTip: PlasmaComponents3.ToolTip {
        id: tip
        objectName: "panelToolTip"
        leftPadding: 10
        rightPadding: 10
        topPadding: 7
        bottomPadding: 7
        implicitWidth: Math.min(panel.width - 20, contentWidth + leftPadding + rightPadding)
        contentItem: PanelText {
            text: tip.text
            color: panel.ink
            horizontalAlignment: Text.AlignHCenter
            verticalAlignment: Text.AlignVCenter
        }
        background: Rectangle {
            color: Qt.alpha(panel.Kirigami.Theme.backgroundColor, 0.98)
            border.color: Qt.alpha(panel.ink, 0.18)
            radius: 9
        }
    }

    component HeaderButton: PlasmaComponents3.ToolButton {
        id: button
        implicitWidth: 32
        implicitHeight: 32
        padding: 0
        display: Controls.AbstractButton.IconOnly
        contentItem: Item {
            Kirigami.Icon {
                source: button.icon.name
                isMask: true
                color: button.checked ? panel.blue : panel.ink
                anchors.centerIn: parent
                width: 16
                height: width
            }
        }
        background: Rectangle {
            radius: 9
            color: button.checked ? Qt.alpha(panel.accent, 0.16)
                : Qt.alpha(panel.ink, button.down ? 0.15 : button.hovered ? 0.08 : 0)
            border.color: button.visualFocus ? panel.accent : "transparent"
        }
        PanelToolTip { text: button.text }
    }

    component Card: Rectangle {
        property bool selected: false
        property bool hovered: false
        property bool down: false
        property bool focused: false
        radius: 13
        color: Qt.tint(selected ? Qt.alpha(panel.surface, 0.36) : panel.surface,
            Qt.alpha(panel.accent, down ? 0.28 : selected ? 0.15 : hovered ? 0.09 : 0))
        border.color: selected || focused ? Qt.alpha(panel.accent, focused ? 1 : 0.55)
            : Qt.alpha(panel.ink, hovered ? 0.18 : 0.07)
        border.width: focused ? 2 : 1
        Behavior on color { ColorAnimation { duration: Kirigami.Units.shortDuration } }
    }

    component ProfileCard: PlasmaComponents3.RadioDelegate {
        id: profile
        required property string modelData
        readonly property var style: panel.profileStyle(modelData)
        objectName: "profile:" + modelData
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: 46
        horizontalPadding: 10
        verticalPadding: 7
        text: panel.profileLabel(modelData)
        checkable: false
        checked: panel.dataState.selected === modelData
        Accessible.checkable: true
        Accessible.checked: checked
        enabled: panel.canModify && !panel.pending
        opacity: enabled || checked ? 1 : 0.6
        indicator: null
        background: Card {
            selected: profile.checked
            hovered: profile.hovered
            down: profile.down
            focused: profile.visualFocus
        }
        contentItem: RowLayout {
            spacing: 8
            Badge { glyph: profile.style.glyph; tint: profile.style.tint }
            PanelText {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                text: profile.text
                color: profile.checked ? panel.blue : panel.ink
            }
            Glyph {
                visible: profile.checked
                glyph: "check"
                tint: panel.blue
            }
        }
        PanelToolTip { text: profile.text }
        onClicked: panel.selectProfile(modelData)
    }

    component CustomProfiles: PlasmaComponents3.ComboBox {
        id: combo
        objectName: "customProfileBox"
        readonly property int selectedIndex: panel.customProfiles.indexOf(panel.dataState.selected)
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: 46
        topPadding: 7
        bottomPadding: 7
        leftPadding: 10
        rightPadding: 10
        indicator: null
        Accessible.name: panel.tr("自定义方案", "Custom profiles")
        textRole: "modelData"
        model: panel.customProfiles
        currentIndex: selectedIndex
        displayText: !count ? panel.tr("暂无方案", "None saved")
            : selectedIndex < 0 ? panel.tr("请选择", "Select") : panel.dataState.selected
        enabled: count > 0 && panel.canModify && !panel.pending
        opacity: enabled || selectedIndex >= 0 ? 1 : 0.6
        onActivated: index => panel.selectProfile(textAt(index))
        background: Card {
            selected: combo.selectedIndex >= 0
            hovered: combo.hovered
            down: combo.down
            focused: combo.visualFocus
        }
        contentItem: RowLayout {
            spacing: 9
            Badge {
                glyph: "grid"
                tint: panel.dark ? "#c7a1ff" : "#8444cf"
            }
            PanelText { text: panel.tr("自定义方案", "Custom profiles") }
            PanelText {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                horizontalAlignment: Text.AlignRight
                text: combo.displayText
                color: combo.selectedIndex >= 0 ? panel.blue : panel.secondary
            }
            Glyph { glyph: "down"; tint: panel.ink }
        }
        delegate: PlasmaComponents3.ItemDelegate {
            id: option
            required property int index
            required property string modelData
            width: ListView.view.width
            text: modelData
            highlighted: combo.highlightedIndex === index
            contentItem: PanelText {
                text: option.text
                font.weight: option.index === combo.selectedIndex ? Font.Medium : Font.Normal
                verticalAlignment: Text.AlignVCenter
            }
        }
    }

    component FanControl: ColumnLayout {
        id: fan
        required property string title
        required property string readout
        required property int reading
        required property int adjustment
        signal adjusted(int amount)

        spacing: 0
        RowLayout {
            Layout.fillWidth: true
            spacing: 10
            Heading { text: fan.title }
            Caption {
                Layout.fillWidth: true
                text: fan.readout
            }
            Heading {
                objectName: fan.objectName + "Boost"
                color: panel.blue
                text: {
                    if (fan.reading < 0)
                        return panel.tr("不可调", "N/A")
                    const boost = fan.adjustment >= 0 ? fan.adjustment : fan.reading
                    return boost === 0 ? panel.tr("自动", "Auto") : "+" + boost
                }
            }
        }
        PlasmaComponents3.Slider {
            id: slider
            objectName: fan.objectName + "Slider"
            Layout.fillWidth: true
            implicitHeight: 30
            enabled: panel.canAdjustFans && fan.reading >= 0
            from: 0
            to: 255
            stepSize: 1
            value: fan.adjustment >= 0 ? fan.adjustment : Math.max(0, fan.reading)
            Accessible.name: fan.title + panel.tr(" 风扇增量", " fan boost")
            background: Rectangle {
                x: slider.leftPadding + slider.handle.width / 2
                y: Math.round((slider.height - height) / 2)
                width: slider.availableWidth - slider.handle.width
                height: 4
                radius: 2
                color: panel.track
                Rectangle {
                    x: slider.mirrored ? parent.width - width : 0
                    width: slider.position * parent.width
                    height: parent.height
                    radius: 2
                    color: panel.accent
                }
            }
            handle: Item {
                x: slider.leftPadding + slider.visualPosition * (slider.availableWidth - width)
                y: Math.round((slider.height - height) / 2)
                implicitWidth: 20
                implicitHeight: 20
                Rectangle {
                    anchors.fill: parent
                    anchors.margins: -4
                    radius: width / 2
                    color: Qt.alpha(panel.accent, 0.2)
                    opacity: slider.pressed || slider.visualFocus ? 1 : slider.hovered ? 0.6 : 0
                    Behavior on opacity { NumberAnimation { duration: Kirigami.Units.shortDuration } }
                }
                Rectangle {
                    anchors.fill: parent
                    anchors.margins: -1
                    anchors.topMargin: 0
                    anchors.bottomMargin: -2
                    radius: width / 2
                    color: "#16000000"
                }
                Rectangle {
                    anchors.fill: parent
                    radius: width / 2
                    color: panel.dark ? "#f2e8edf6" : "#f8fcfdff"
                    border.color: slider.visualFocus || slider.pressed ? panel.accent : "#20000000"
                    border.width: slider.visualFocus || slider.pressed ? 2 : 1
                }
            }
            onMoved: {
                fan.adjusted(Math.round(value))
                if (!pressed)
                    panel.applyFans()
            }
            onPressedChanged: {
                if (!pressed)
                    panel.applyFans()
            }
        }
    }

    component DurationSelector: Rectangle {
        id: duration
        objectName: "fanDuration"
        readonly property int currentValue: panel.selectedFanDuration
        readonly property var options: [0, 300, 900, 1800]

        enabled: panel.canAdjustFans && panel.hasAdjustableFan
        opacity: enabled ? 1 : 0.55
        implicitWidth: segments.implicitWidth + 6
        implicitHeight: 38
        radius: 12
        color: Qt.alpha(panel.ink, panel.dark ? 0.1 : 0.06)
        RowLayout {
            id: segments
            anchors.fill: parent
            anchors.margins: 3
            spacing: 2
            Repeater {
                model: duration.options
                PlasmaComponents3.RadioDelegate {
                    id: segment
                    required property int modelData
                    objectName: "duration:" + modelData
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    horizontalPadding: 8
                    verticalPadding: 0
                    indicator: null
                    checkable: false
                    checked: duration.currentValue === modelData
                    Accessible.checkable: true
                    Accessible.checked: checked
                    Accessible.name: panel.tr("持续时间 ", "Duration ") + text
                    text: modelData === 0 ? panel.tr("不限时", "No limit")
                        : panel.tr("%1 分钟", "%1 min").arg(modelData / 60)
                    contentItem: PanelText {
                        text: segment.text
                        color: segment.checked ? panel.blue : panel.ink
                        horizontalAlignment: Text.AlignHCenter
                        verticalAlignment: Text.AlignVCenter
                    }
                    background: Rectangle {
                        radius: 9
                        color: segment.checked ? panel.surface
                            : Qt.alpha(panel.ink, segment.down ? 0.12 : segment.hovered ? 0.06 : 0)
                        border.color: segment.visualFocus ? panel.accent : "transparent"
                    }
                    onClicked: {
                        draft.seconds = modelData
                        panel.applyFans()
                    }
                }
            }
        }
    }

    component ActionButton: PlasmaComponents3.Button {
        id: action
        property alias labelColor: actionLabel.color
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: 34
        padding: 0
        contentItem: PanelText {
            id: actionLabel
            text: action.text
            color: action.enabled ? Kirigami.Theme.textColor : panel.secondary
            opacity: 1
            horizontalAlignment: Text.AlignHCenter
            verticalAlignment: Text.AlignVCenter
        }
        background: Rectangle {
            radius: 9
            opacity: action.enabled ? 1 : 0.5
            color: Qt.alpha(panel.ink, action.down ? 0.2 : action.hovered ? 0.14 : 0.09)
            border.color: action.visualFocus ? panel.accent : "transparent"
        }
    }

    ColumnLayout {
        id: layout
        anchors.fill: parent
        anchors.margins: 12
        spacing: 10

        RowLayout {
            Layout.fillWidth: true
            spacing: 6
            Badge {
                Layout.rightMargin: 4
                glyph: "power"
                tint: panel.blue
                size: 40
            }
            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 2
                Heading {
                    Layout.fillWidth: true
                    font.pixelSize: 18
                    objectName: "panelHeading"
                    text: panel.tr("电源管理", "Power")
                }
                Caption {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    objectName: "powerSummary"
                    text: panel.dataState.summary || panel.tr("正在读取电源状态…", "Reading power status…")
                }
            }
            HeaderButton {
                objectName: "settingsButton"
                text: panel.tr("打开性能方案", "Manage profiles")
                icon.name: "configure"
                onClicked: {
                    panel.discardDraft()
                    panel.command("settings", "")
                }
            }
            HeaderButton {
                objectName: "pinButton"
                text: panel.pinned ? panel.tr("取消固定", "Unpin panel") : panel.tr("固定面板", "Pin panel")
                icon.name: panel.pinned ? "window-unpin" : "window-pin"
                checkable: true
                checked: panel.pinned
                onClicked: panel.pinned = checked
            }
            HeaderButton {
                objectName: "backButton"
                text: panel.tr("关闭", "Close")
                icon.name: "window-close-symbolic"
                onClicked: panel.closePanel()
            }
        }

        PlasmaComponents3.ScrollView {
            id: overviewScroll
            objectName: "overviewScroll"
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.minimumHeight: 0
            contentWidth: availableWidth
            contentHeight: overview.implicitHeight
            Controls.ScrollBar.horizontal.policy: Controls.ScrollBar.AlwaysOff

            ColumnLayout {
                id: overview
                width: overviewScroll.availableWidth
                spacing: 10
                RowLayout {
                    Layout.fillWidth: true
                    Heading { text: panel.tr("性能方案", "Profiles") }
                    Caption {
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        horizontalAlignment: Text.AlignRight
                        objectName: "profileTitle"
                        text: panel.profileLabel(panel.dataState.title || panel.dataState.selected
                            || panel.tr("自定义", "Custom"))
                    }
                }
                GridLayout {
                    Layout.fillWidth: true
                    uniformCellWidths: true
                    visible: panel.profiles.length > 0
                    columns: panel.profiles.length > 1 ? 2 : 1
                    rowSpacing: 8
                    columnSpacing: 8
                    Repeater {
                        model: panel.profiles
                        ProfileCard {}
                    }
                }
                CustomProfiles {}
                RowLayout {
                    Layout.fillWidth: true
                    Heading { text: panel.tr("临时调节风扇", "Temporary fan settings") }
                    Item { Layout.fillWidth: true }
                    Caption { text: panel.temporary ? panel.tr("临时调节中", "Temporary") : panel.tr("增量 0–255", "Boost 0–255") }
                }
                PlasmaComponents3.Frame {
                    objectName: "fanFrame"
                    Layout.fillWidth: true
                    horizontalPadding: 14
                    topPadding: 10
                    bottomPadding: 6
                    background: Card {}
                    contentItem: ColumnLayout {
                        spacing: 3
                        FanControl {
                            objectName: "cpu"
                            Layout.fillWidth: true
                            title: "CPU"
                            readout: panel.dataState.cpuText || ""
                            reading: panel.cpuReading
                            adjustment: draft.cpu
                            onAdjusted: amount => draft.cpu = amount
                        }
                        FanControl {
                            objectName: "gpu"
                            Layout.fillWidth: true
                            title: "GPU"
                            readout: panel.dataState.gpuText || ""
                            reading: panel.gpuReading
                            adjustment: draft.gpu
                            onAdjusted: amount => draft.gpu = amount
                        }
                    }
                }
                RowLayout {
                    Layout.fillWidth: true
                    visible: panel.showFanActions
                    PanelText {
                        Layout.fillWidth: true
                        color: panel.secondary
                        text: panel.tr("持续时间", "Duration")
                    }
                    DurationSelector {}
                }
            }
        }

        ColumnLayout {
            Layout.fillWidth: true
            spacing: 10
            RowLayout {
                Layout.fillWidth: true
                Layout.minimumHeight: 30
                spacing: 6
                PlasmaComponents3.BusyIndicator {
                    visible: panel.working
                    running: visible
                    Layout.preferredWidth: 18
                    Layout.preferredHeight: 18
                }
                Caption {
                    id: pendingStatus
                    objectName: "pendingStatus"
                    Layout.fillWidth: true
                    visible: !!text && !panel.notice
                    color: panel.blue
                    text: {
                        if (panel.recovery)
                            return panel.tr("等待恢复", "Waiting to restore settings")
                        if (!panel.temporary)
                            return ""
                        if (panel.unlimited)
                            return panel.tr("风扇临时调节 · 不限时", "Temporary fan settings · No time limit")
                        const time = Math.floor(panel.remaining / 60) + ":"
                            + ("0" + panel.remaining % 60).slice(-2)
                        return panel.tr("风扇临时调节 · 剩余 %1", "Temporary fan settings · %1 left").arg(time)
                    }
                }
                Caption {
                    objectName: "fanHint"
                    Layout.fillWidth: true
                    visible: !pendingStatus.visible
                    wrapMode: Text.Wrap
                    maximumLineCount: 3
                    text: {
                        if (panel.notice)
                            return panel.notice
                        if (!panel.hasAdjustableFan)
                            return panel.tr("设备未提供可调节的风扇。", "No adjustable fans found.")
                        if (panel.selectedFanDuration)
                            return panel.tr("松开滑块后立即生效，到期后恢复原值。",
                                "Release the slider to adjust the fan. The timer restores the previous settings.")
                        return panel.tr("松开滑块即生效。可手动恢复，自动切换方案或退出时也会恢复。",
                            "Release to apply. Fans reset when you select Restore, switch profiles or quit.")
                    }
                }
            }
            RowLayout {
                Layout.fillWidth: true
                uniformCellSizes: true
                spacing: 8
                ActionButton {
                    objectName: "autoFansButton"
                    labelColor: panel.ink
                    visible: panel.showFanActions
                    text: {
                        if (panel.cpuReading < 0 && panel.gpuReading >= 0)
                            return panel.tr("GPU 风扇自动", "Auto GPU fan")
                        if (panel.gpuReading < 0 && panel.cpuReading >= 0)
                            return panel.tr("CPU 风扇自动", "Auto CPU fan")
                        return panel.tr("双风扇自动", "Auto fan control")
                    }
                    enabled: panel.canAdjustFans && ((draft.cpu < 0 ? panel.cpuReading : draft.cpu) > 0
                        || (draft.gpu < 0 ? panel.gpuReading : draft.gpu) > 0)
                    onClicked: {
                        if (panel.cpuReading >= 0)
                            draft.cpu = 0
                        if (panel.gpuReading >= 0)
                            draft.gpu = 0
                        panel.applyFans()
                    }
                }
                ActionButton {
                    objectName: "revertButton"
                    visible: panel.pending && (panel.temporary || panel.recovery)
                    enabled: !panel.working
                    text: panel.tr("恢复原值", "Restore")
                    onClicked: {
                        panel.discardDraft()
                        panel.command("revert", "")
                    }
                }
            }
        }
    }
}
