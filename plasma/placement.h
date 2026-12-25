#pragma once

#include <QRect>
#include <algorithm>
#include <cmath>

namespace Placement {

// Plasma sends screen-local pixels when KScreen scales XWayland clients.
// Qt's wl_output scale is an integer even for a fractional-scale surface.
inline QPoint logicalPoint(const QRect &geometry, const QSize &mode, QPoint point)
{
    if (mode.isEmpty() || geometry.isEmpty()) {
        return point;
    }
    const qreal ratio = std::max(qreal(mode.width()) / geometry.width(),
                                 qreal(mode.height()) / geometry.height());
    const qreal scale = std::round(ratio * 120) / 120;
    if (scale <= 0) {
        return point;
    }
    const QPoint local = point - geometry.topLeft();
    QPoint scaled = local / scale;
    if (QRect(QPoint(), mode).contains(local)) {
        scaled = QPoint(std::min(scaled.x(), geometry.width() - 1),
                        std::min(scaled.y(), geometry.height() - 1));
    }
    return geometry.topLeft() + scaled;
}

inline Qt::Edge closestEdge(const QRect &screen, const QPoint &point)
{
    const int top = point.y() - screen.top();
    const int bottom = screen.bottom() - point.y();
    const int left = point.x() - screen.left();
    const int right = screen.right() - point.x();
    const int nearest = std::min({top, bottom, left, right});
    if (nearest == top) {
        return Qt::TopEdge;
    }
    if (nearest == bottom) {
        return Qt::BottomEdge;
    }
    return nearest == left ? Qt::LeftEdge : Qt::RightEdge;
}

inline QRect popup(const QRect &area, QSize size, Qt::Edge edge, const QPoint &point)
{
    const auto fit = [](int center, int length, int origin, int extent) {
        return std::clamp(center - length / 2, origin, origin + std::max(0, extent - length));
    };
    int x = fit(point.x(), size.width(), area.x(), area.width());
    int y = fit(point.y(), size.height(), area.y(), area.height());
    if (edge == Qt::TopEdge || edge == Qt::BottomEdge) {
        y = edge == Qt::TopEdge ? area.top() : area.bottom() - size.height() + 1;
    } else {
        x = edge == Qt::LeftEdge ? area.left() : area.right() - size.width() + 1;
    }
    return QRect(QPoint(x, y), size);
}

}
