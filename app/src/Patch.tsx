// Hiển thị bản vá unified diff: tô dòng thêm/xoá/siêu dữ liệu. Dùng chung cho tab Việc và xem tệp.

/** Phân loại từng dòng. Dòng "---"/"+++" chỉ là tiêu đề tệp khi nằm trước "@@" đầu tiên của mỗi phần tệp. */
function classify(lines: string[]): string[] {
  let inHunk = false;
  return lines.map((line) => {
    if (line.startsWith("diff ")) {
      inHunk = false;
      return "meta";
    }
    if (line.startsWith("@@")) {
      inHunk = true;
      return "meta";
    }
    if (!inHunk && (line.startsWith("+++") || line.startsWith("---"))) return "meta";
    if (line.startsWith("+")) return "add";
    if (line.startsWith("-")) return "del";
    return "";
  });
}

export function Patch({ text }: { text: string }) {
  const lines = text.split("\n");
  const classes = classify(lines);
  return (
    <pre className="patch">
      {lines.map((line, i) => (
        <span key={i} className={classes[i]}>{line}{"\n"}</span>
      ))}
    </pre>
  );
}
