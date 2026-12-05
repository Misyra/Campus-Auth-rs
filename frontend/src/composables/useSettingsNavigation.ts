/** 设置页的分区定位请求总线：命令面板等外部入口请求切换到某分区。 */
import { readonly, shallowRef } from "vue";

const sectionRequest = shallowRef<{ id: string } | null>(null);

/** 每次创建新请求，重复选择同一分区也可重置筛选和滚动位置。 */
export function useSettingsNavigation() {
  return {
    sectionRequest: readonly(sectionRequest),
    requestSection: (id: string) => { sectionRequest.value = { id }; },
  };
}
