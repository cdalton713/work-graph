export const PLAN_REVIEW_GROUP = "plan-review";
export const PLAN_REVIEW_PREFIX = "plan-review:";
export const PLAN_REVIEW_LEVELS = ["on"] as const;
export const PLAN_REVIEW_DEFAULT = "off";
export const PLAN_REVIEW_LABEL = `${PLAN_REVIEW_PREFIX}${PLAN_REVIEW_LEVELS[0]}`;
export const PLAN_REVIEW_HELP = "Plan review: a different agent reads the plan before workers start. Graph review after the plan loads; readiness review before each wave starts. Costs one or two reviewer jobs per graph change and per wave, and a wait of minutes before dispatch.";

export function planReviewOf(labels?: { name: string; parent: { name: string } | null }[]): boolean {
  return labels?.some(({ name, parent }) => parent?.name.toLowerCase() === PLAN_REVIEW_GROUP && name === PLAN_REVIEW_LABEL) ?? false;
}
