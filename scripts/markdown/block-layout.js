// Keep Mermaid's equal-width columns, with each row sized to its own content.
export function sizeCompactBlocks(root, padding) {
  const grids = new Map();

  function measure(block) {
    block.size ??= { width: 0, height: 0, x: 0, y: 0 };
    if (!block.children?.length) return;

    const columns = block.columns > 0 ? block.columns : block.children.length;
    const rows = [{ cells: [], height: 0 }];
    let used = 0;
    let columnWidth = 0;
    for (const child of block.children) {
      measure(child);
      if (used === columns) {
        rows.push({ cells: [], height: 0 });
        used = 0;
      }
      const span = Math.min(Math.max(1, child.widthInColumns ?? 1), columns - used);
      child.widthInColumns = span;
      const row = rows.at(-1);
      row.cells.push({ child, span });
      row.height = Math.max(row.height, child.size.height);
      used += span;
      columnWidth = Math.max(columnWidth, (child.size.width - (span - 1) * padding) / span);
    }
    block.size.width = columns * columnWidth + (columns + 1) * padding;
    block.size.height = rows.reduce((total, row) => total + row.height + padding, padding);
    grids.set(block, { columns, rows });
  }

  function fit(block, width, height) {
    block.size.width = width;
    block.size.height = height;
    const grid = grids.get(block);
    if (!grid) return;

    const columnWidth = (width - (grid.columns + 1) * padding) / grid.columns;
    for (const row of grid.rows) {
      for (const { child, span } of row.cells) {
        const childWidth = span * columnWidth + (span - 1) * padding;
        fit(child, childWidth, row.height);
      }
    }
  }

  measure(root);
  fit(root, root.size.width, root.size.height);
}

export function positionCompactBlockLabel(element, padding) {
  const rect = element.querySelector('.label-container');
  const label = element.querySelector('.label');
  if (!(rect instanceof SVGRectElement) || !label) return;

  element.classList.add('compact-block');
  const style = getComputedStyle(rect);
  for (const radius of ['rx', 'ry']) {
    if (style[radius].endsWith('px')) rect.setAttribute(radius, String(parseFloat(style[radius])));
  }
  const lines = label.querySelectorAll('.text-outer-tspan');
  if (!lines.length) return;

  const anchor = getComputedStyle(lines[0]).textAnchor;
  if (anchor === 'middle') return;
  // Positioned blocks put the label origin at the center of the rectangle.
  const inset = rect.width.baseVal.value / 2 - padding;
  for (const line of lines) {
    line.setAttribute('x', String(anchor === 'start' ? -inset : inset));
  }
}
