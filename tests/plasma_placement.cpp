#include "placement.h"
#include <cassert>

int main()
{
    const QRect screen(0, 0, 1745, 982);
    const QSize mode(1920, 1080);
    const QSize size(437, 507);
    const QPoint click = Placement::logicalPoint(screen, mode, QPoint(1582, 18));
    assert(click == QPoint(1438, 16));
    assert(Placement::logicalPoint(screen, mode, QPoint(1919, 1079)) == screen.bottomRight());
    assert(Placement::logicalPoint(screen, QSize(), click) == click);
    assert(Placement::closestEdge(screen, click) == Qt::TopEdge);
    const auto top = Placement::popup(screen, size, Qt::TopEdge, click);
    assert(top.center().x() == click.x() && top.top() == 0);

    const QRect other(-1280, -80, 1280, 800);
    const QPoint scaled = Placement::logicalPoint(other, QSize(1920, 1200), QPoint(-530, -50));
    assert(scaled == QPoint(-780, -60));
    const QRect work = other.adjusted(64, 48, -72, -52);
    for (const auto &point : {QPoint(-600, -56), QPoint(-600, 695), QPoint(-1250, 300), QPoint(-40, 300)}) {
        const auto edge = Placement::closestEdge(other, point);
        const QRect panel = Placement::popup(work, size, edge, point);
        assert(work.contains(panel));
        if (point.y() < work.top()) {
            assert(edge == Qt::TopEdge && panel.top() == work.top());
        } else if (point.y() > work.bottom()) {
            assert(edge == Qt::BottomEdge && panel.bottom() == work.bottom());
        } else if (point.x() < work.left()) {
            assert(edge == Qt::LeftEdge && panel.left() == work.left());
        } else {
            assert(edge == Qt::RightEdge && panel.right() == work.right());
        }
    }
    assert(Placement::popup(work, size, Qt::TopEdge, other.topRight()).topRight() == work.topRight());
}
