import {t as translateMessage} from "../../../i18n";
export function EmptyView() {
  return (
    <div className="flex items-center justify-center h-full">
      <div className="text-center">
        <div className="text-ink-dull text-sm">
          {translateMessage("Select a place from the sidebar to browse files")}</div>
      </div>
    </div>
  );
}