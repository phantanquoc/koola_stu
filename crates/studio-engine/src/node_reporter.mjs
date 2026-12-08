// Reporter của KOOLA_Studio cho `node --test` (engine ghi file này cạnh file báo cáo; xem testrun.rs).
// Reporter `junit` có sẵn của Node 22 không ghi đường dẫn file, nên mã test của hai file khác nhau trùng tên sẽ va nhau và phụ thuộc
// thứ tự file xong. Reporter này ghi mỗi test đã xong thành một dòng JSON: { file, names, status, type }.
//   - file: đường dẫn tuyệt đối của file test (đã đổi từ file:// nếu cần), có thể rỗng.
//   - names: chuỗi tên từ ngoài vào trong, theo cấp lồng `nesting` TÍNH RIÊNG CHO TỪNG FILE (file chạy song song nên các sự kiện
//     của file khác nhau xen kẽ).
//   - status: passed | failed | skipped.
//   - type: test | file. `file` = file không nạp được (mục cấp cao nhất hỏng, không có test con): names rỗng.
// Suite chỉ được ghi khi chính nó hỏng mà không test con nào hỏng (ví dụ hook lỗi); suite qua hay hỏng vì test con thì bỏ qua.
import { fileURLToPath } from 'node:url';
import { relative } from 'node:path';

function toPath(file) {
  if (typeof file !== 'string' || file === '') return '';
  if (file.startsWith('file:')) {
    try {
      return fileURLToPath(file);
    } catch {
      return file;
    }
  }
  return file;
}

function same(a, b) {
  return a.replaceAll('\\', '/') === b.replaceAll('\\', '/');
}

export default async function* nodeReporter(source) {
  // file -> ngăn xếp các mục đang chạy, phần tử ở chỉ số `nesting`.
  const stacks = new Map();
  for await (const event of source) {
    const { type, data } = event;
    if (type !== 'test:start' && type !== 'test:pass' && type !== 'test:fail') continue;
    const file = toPath(data.file);
    const nesting = Number.isInteger(data.nesting) ? data.nesting : 0;
    let stack = stacks.get(file);
    if (!stack) {
      stack = [];
      stacks.set(file, stack);
    }
    if (type === 'test:start') {
      stack.length = nesting;
      if (nesting > 0 && stack[nesting - 1]) stack[nesting - 1].children = true;
      stack[nesting] = { name: String(data.name), children: false, failedChild: false };
      continue;
    }
    const entry = stack[nesting] ?? { name: String(data.name), children: false, failedChild: false };
    const failed = type === 'test:fail';
    const kind = data.details?.type === 'suite' ? 'suite' : 'test';
    const names = [...stack.slice(0, nesting).map((e) => e?.name ?? ''), entry.name];
    if (failed) for (let i = 0; i < nesting; i++) if (stack[i]) stack[i].failedChild = true;
    stack.length = nesting;

    let status = failed ? 'failed' : data.skip || data.todo ? 'skipped' : 'passed';
    let out = { file, names, status, type: 'test' };
    if (kind === 'suite') {
      // Suite qua, hoặc hỏng chỉ vì test con hỏng: các test con đã được ghi.
      if (!failed || entry.failedChild) continue;
    } else if (failed && entry.children && entry.failedChild) {
      continue; // test có test con (t.test) hỏng vì con hỏng
    } else if (failed && nesting === 0 && !entry.children && file !== '' && (same(entry.name, file) || same(entry.name, relative(process.cwd(), file)))) {
      // File không nạp được: Node báo một mục cấp cao nhất mang tên file, không có con.
      out = { file, names: [], status: 'failed', type: 'file' };
    }
    yield JSON.stringify(out) + '\n';
  }
}
