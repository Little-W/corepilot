#include <KWindowEffects>
#include <LayerShellQt/Window>
#include <QCoreApplication>
#include <QDir>
#include <QEvent>
#include <QGuiApplication>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QKeyEvent>
#include <QPointer>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickWindow>
#include <QScreen>
#include <QSettings>
#include <QStandardPaths>
#include <QSocketNotifier>
#include <QTimer>
#include <QtGui/qguiapplication_platform.h>
#include <wayland-client.h>

#include <algorithm>
#include <cerrno>
#include <cstdio>
#include <deque>
#include <cstring>
#include <unistd.h>

#include "placement.h"

namespace {
constexpr qsizetype MaxLineSize = 1024 * 1024;

KWindowEffects::SlideFromLocation slideFrom(Qt::Edge edge)
{
    switch (edge) {
    case Qt::TopEdge:
        return KWindowEffects::TopEdge;
    case Qt::BottomEdge:
        return KWindowEffects::BottomEdge;
    case Qt::LeftEdge:
        return KWindowEffects::LeftEdge;
    case Qt::RightEdge:
        return KWindowEffects::RightEdge;
    }
    return KWindowEffects::NoEdge;
}

struct Output {
    wl_output *handle = nullptr;
    QString name;
    QSize mode;
    bool rotated = false;
};

struct Desktop {
    bool layerShell = false;
    bool blur = false;
    std::deque<Output> outputs;
};

void inspectDesktop(QGuiApplication &app, Desktop &desktop)
{
    auto *native = app.nativeInterface<QNativeInterface::QWaylandApplication>();
    if (!native || !native->display()) {
        return;
    }

    static const wl_output_listener outputListener = {
        [](void *data, wl_output *, int, int, int, int, int, const char *, const char *, int transform) {
            static_cast<Output *>(data)->rotated = (transform & 1) != 0;
        },
        [](void *data, wl_output *, uint32_t flags, int w, int h, int) {
            if (flags & WL_OUTPUT_MODE_CURRENT) {
                static_cast<Output *>(data)->mode = QSize(w, h);
            }
        },
        [](void *, wl_output *) {},
        [](void *, wl_output *, int) {},
        [](void *data, wl_output *, const char *name) { static_cast<Output *>(data)->name = QString::fromUtf8(name); },
        [](void *, wl_output *, const char *) {},
    };
    static const wl_registry_listener listener = {
        [](void *data, wl_registry *registry, uint32_t id, const char *interface, uint32_t version) {
            auto &desktop = *static_cast<Desktop *>(data);
            if (std::strcmp(interface, "zwlr_layer_shell_v1") == 0 && version >= 4) {
                desktop.layerShell = true;
            } else if (std::strcmp(interface, "org_kde_kwin_blur_manager") == 0 ||
                       std::strcmp(interface, "ext_background_effect_manager_v1") == 0) {
                desktop.blur = true;
            } else if (std::strcmp(interface, "wl_output") == 0 && version >= 4) {
                auto &output = desktop.outputs.emplace_back();
                output.handle = static_cast<wl_output *>(wl_registry_bind(registry, id, &wl_output_interface, 4));
                wl_output_add_listener(output.handle, &outputListener, &output);
            }
        },
        [](void *, wl_registry *, uint32_t) {},
    };
    auto *display = native->display();
    auto *queue = wl_display_create_queue(display);
    auto *wrapper = static_cast<wl_display *>(wl_proxy_create_wrapper(display));
    wl_proxy_set_queue(reinterpret_cast<wl_proxy *>(wrapper), queue);
    auto *registry = wl_display_get_registry(wrapper);
    wl_proxy_wrapper_destroy(wrapper);
    wl_registry_add_listener(registry, &listener, &desktop);
    if (wl_display_roundtrip_queue(display, queue) >= 0 && !desktop.outputs.empty()) {
        wl_display_roundtrip_queue(display, queue);
    }
    for (auto &output : desktop.outputs) {
        wl_output_release(output.handle);
        output.handle = nullptr;
        if (output.rotated) {
            output.mode.transpose();
        }
    }
    wl_registry_destroy(registry);
    wl_event_queue_destroy(queue);
}

QScreen *trayScreen(const Desktop &desktop, QPoint &point)
{
    if (point.isNull() || point == QPoint(-1, -1)) {
        return nullptr;
    }
    const auto file = QStandardPaths::locate(QStandardPaths::GenericConfigLocation, QStringLiteral("kdeglobals"));
    const bool scaled = file.isEmpty() || QSettings(file, QSettings::IniFormat)
        .value(QStringLiteral("KScreen/XwaylandClientsScale"), true).toBool();
    if (scaled) {
        for (auto *screen : QGuiApplication::screens()) {
            for (const auto &output : desktop.outputs) {
                if (output.name != screen->name()) {
                    continue;
                }
                const QPoint logical = Placement::logicalPoint(screen->geometry(), output.mode, point);
                if (screen->geometry().contains(logical)) {
                    point = logical;
                    return screen;
                }
            }
        }
    }
    return QGuiApplication::screenAt(point);
}

class Host : public QObject
{
    Q_OBJECT
    Q_PROPERTY(QVariantMap state READ state NOTIFY stateChanged)

public:
    Host(QGuiApplication &app, QPoint point, bool standby)
        : app(app)
        , point(point)
        , standby(standby)
        , input(STDIN_FILENO, QSocketNotifier::Read)
    {
        engine.rootContext()->setContextProperty(QStringLiteral("host"), this);
        connect(&input, &QSocketNotifier::activated, this, &Host::readInput);
        app.installEventFilter(this);
    }

    QVariantMap state() const { return currentState; }

    bool prepare()
    {
        const QDir directory(QCoreApplication::applicationDirPath());
        engine.load(QUrl::fromLocalFile(directory.filePath(QStringLiteral("Main.qml"))));
        if (engine.rootObjects().isEmpty()) {
            return false;
        }
        window = qobject_cast<QQuickWindow *>(engine.rootObjects().constFirst());
        return window != nullptr;
    }

    Q_INVOKABLE void send(const QString &op, const QString &value)
    {
        const QJsonObject message{{QStringLiteral("op"), op}, {QStringLiteral("value"), value}};
        const QByteArray line = QJsonDocument(message).toJson(QJsonDocument::Compact) + '\n';
        if (std::fwrite(line.constData(), 1, line.size(), stdout) != size_t(line.size())
            || std::fflush(stdout) != 0) {
            app.exit(1);
        }
    }

signals:
    void stateChanged();

protected:
    bool eventFilter(QObject *object, QEvent *event) override
    {
        if (window && (event->type() == QEvent::ShortcutOverride || event->type() == QEvent::KeyPress)
            && static_cast<QKeyEvent *>(event)->key() == Qt::Key_Escape) {
            if (event->type() == QEvent::KeyPress) {
                window->close();
            }
            event->accept();
            return true;
        }
        return QObject::eventFilter(object, event);
    }

private:
    void readInput()
    {
        char bytes[8192];
        const ssize_t count = ::read(STDIN_FILENO, bytes, sizeof(bytes));
        if (count <= 0) {
            if (count < 0 && (errno == EINTR || errno == EAGAIN)) {
                return;
            }
            input.setEnabled(false);
            app.exit(count == 0 ? 0 : 1);
            return;
        }
        pending.append(bytes, count);
        qsizetype start = 0;
        for (qsizetype end; (end = pending.indexOf('\n', start)) >= 0; start = end + 1) {
            if (end - start > MaxLineSize) {
                break;
            }
            const auto document = QJsonDocument::fromJson(pending.sliced(start, end - start));
            if (!document.isObject()) {
                continue;
            }
            auto frame = document.object();
            if (standby && !shown) {
                const auto position = frame.value(QStringLiteral("show")).toArray();
                const auto initial = frame.value(QStringLiteral("state"));
                if (position.size() != 2 || !position.at(0).isDouble() || !position.at(1).isDouble()
                    || !initial.isObject()) {
                    continue;
                }
                point = QPoint(position.at(0).toInt(), position.at(1).toInt());
                frame = initial.toObject();
            }
            currentState = frame.toVariantMap();
            if (window) {
                emit stateChanged();
            }
            if (!shown && ((!window && !prepare()) || !showPanel())) {
                input.setEnabled(false);
                app.exit(1);
                return;
            }
        }
        pending.remove(0, start);
        if (pending.size() > MaxLineSize) {
            std::fputs("corepilot-plasma: input line exceeds 1 MiB\n", stderr);
            input.setEnabled(false);
            app.exit(1);
        }
    }

    bool showPanel()
    {
        Desktop desktop;
        inspectDesktop(app, desktop);
        auto *clicked = trayScreen(desktop, point);
        auto *screen = clicked ? clicked : QGuiApplication::primaryScreen();
        if (!screen) {
            return false;
        }
        window->setScreen(screen);
        if (!clicked) {
            point = screen->geometry().topRight();
        }
        edge = Placement::closestEdge(screen->geometry(), point);
        if (desktop.layerShell || app.platformName() == QLatin1String("xcb")) {
            window->setProperty("attachedEdge", int(edge));
        }
        if (!desktop.blur && app.platformName().startsWith(QLatin1String("wayland"))) {
            window->setProperty("solid", true);
        }
        if (desktop.layerShell) {
            layer = LayerShellQt::Window::get(window);
            layer->setScreen(screen);
            layer->setLayer(LayerShellQt::Window::LayerTop);
            layer->setExclusiveZone(0);
            layer->setKeyboardInteractivity(LayerShellQt::Window::KeyboardInteractivityOnDemand);
            layer->setScope(QStringLiteral("corepilot-power-tray"));
        }
        position();
        connect(window, &QWindow::widthChanged, this, &Host::position);
        connect(window, &QWindow::heightChanged, this, &Host::position);
        connect(window, &QWindow::visibleChanged, this, [this](bool visible) {
            if (!visible) {
                app.quit();
            }
        });
        connect(window, &QWindow::activeChanged, this, [this] {
            if (window->isActive()) {
                focused = true;
            } else if (focused) {
                QTimer::singleShot(0, this, &Host::dismissIfInactive);
            }
        });
        connect(&app, &QGuiApplication::focusWindowChanged, this, [this] {
            if (focused) {
                QTimer::singleShot(0, this, &Host::dismissIfInactive);
            }
        });
        connect(window, &QQuickWindow::frameSwapped, this, [this] {
            send(QStringLiteral("ready"), QString());
        }, Qt::ConnectionType(Qt::SingleShotConnection | Qt::QueuedConnection));
        // KWin uses the final window geometry to clip the slide at the panel.
        KWindowEffects::slideWindow(window, slideFrom(edge));
        shown = true;
        window->show();
        if (!layer) {
            window->requestActivate();
        }
        return true;
    }

    void dismissIfInactive()
    {
        if (!window || !window->isVisible()) {
            return;
        }
        for (auto *focus = QGuiApplication::focusWindow(); focus; focus = focus->transientParent()) {
            if (focus == window) {
                return;
            }
        }
        if (!window->isActive() && !window->property("pinned").toBool()) {
            window->close();
        }
    }

    void position()
    {
        auto *screen = window->screen();
        if (!screen) {
            return;
        }
        const QRect available = screen->availableGeometry().intersected(screen->geometry());
        const QRect bounds = layer || available.isEmpty() ? screen->geometry() : available;
        const QRect popup = Placement::popup(bounds, window->size(), edge, point);
        if (layer) {
            // KWin places a zero-exclusive-zone layer within the panel work area.
            // Only the coordinate parallel to the panel needs a margin.
            using Layer = LayerShellQt::Window;
            const bool right = popup.center().x() > bounds.center().x();
            const bool top = popup.center().y() <= bounds.center().y();
            layer->setAnchors(Layer::Anchors(right ? Layer::AnchorRight : Layer::AnchorLeft)
                              | (top ? Layer::AnchorTop : Layer::AnchorBottom));
            layer->setMargins(QMargins(right ? 0 : popup.left() - bounds.left(),
                                       top ? popup.top() - bounds.top() : 0,
                                       right ? bounds.right() - popup.right() : 0,
                                       top ? 0 : bounds.bottom() - popup.bottom()));
            layer->setDesiredSize(popup.size());
        } else {
            window->setPosition(popup.topLeft());
        }
    }

    QGuiApplication &app;
    QPoint point;
    const bool standby;
    QSocketNotifier input;
    QByteArray pending;
    QVariantMap currentState;
    QPointer<QQuickWindow> window;
    LayerShellQt::Window *layer = nullptr;
    Qt::Edge edge = Qt::TopEdge;
    bool shown = false;
    bool focused = false;
    QQmlApplicationEngine engine;
};
}

int main(int argc, char **argv)
{
    QGuiApplication app(argc, argv);
    app.setDesktopFileName(QStringLiteral("io.corepilot.CorePilot"));
    const auto args = app.arguments();
    const bool standby = args.size() == 2 && args.at(1) == QStringLiteral("--standby");
    bool validX = false;
    bool validY = false;
    const int x = args.value(1).toInt(&validX);
    const int y = args.value(2).toInt(&validY);
    if (!standby && (args.size() != 3 || !validX || !validY)) {
        std::fputs("Usage: corepilot-plasma X Y | --standby\n", stderr);
        return 2;
    }
    Host host(app, QPoint(x, y), standby);
    if (standby) {
        if (!host.prepare()) {
            return 1;
        }
        host.send(QStringLiteral("prepared"), QString());
    }
    return app.exec();
}

#include "main.moc"
