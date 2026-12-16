//! Common input for the standalone probe and the production reader benchmark.
pub const QUERIES: [&str; 8] = [
    "xyz", "png", "資料", "報告", "設計", "写真", "翻訳", "資料x",
];
pub fn rows(varied: bool) -> Vec<String> {
    (0..100_000)
        .map(|i| {
            let dir = if i < 1000 { "資料xyz" } else { "画像" };
            let title = if i % 100 == 0 {
                "報告"
            } else if i % 2 == 1 {
                "設計"
            } else {
                "作業"
            };
            let ext = ["png", "rs", "txt", "dat"][i % 4];
            if varied {
                let id = (i as u64).wrapping_mul(0x9e3779b97f4a7c15);
                let words = [
                    "営業",
                    "経理",
                    "会議",
                    "東京",
                    "製品",
                    "検証",
                    "開発",
                    "議事録",
                    "見積",
                    "契約",
                    "大阪",
                    "集計",
                    "請求",
                    "管理",
                    "広報",
                    "月次",
                    "進捗",
                    "出荷",
                    "予算",
                    "発注",
                    "原稿",
                    "制作",
                    "在庫",
                    "人事",
                    "計画",
                    "社内",
                    "仕様",
                    "調査",
                    "注文",
                    "確認",
                    "試作",
                    "研修",
                ];
                let a = words[((id >> 32) & 31) as usize];
                let b = words[((id >> 48) & 31) as usize];
                return format!(
                    "project_{:04}{}{dir}_{title}_写真_{a}{b}_{id:016x}.{ext}",
                    i / 1000,
                    std::path::MAIN_SEPARATOR
                );
            }
            format!(
                "project_{:04}{}{dir}_{title}_写真_{i:05}.{ext}",
                i / 1000,
                std::path::MAIN_SEPARATOR
            )
        })
        .collect()
}
