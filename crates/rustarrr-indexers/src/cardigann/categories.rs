use crate::cardigann::schema::Caps;

pub fn category_name_to_id(name: &str) -> Option<u32> {
    let trimmed = name.trim();
    if let Ok(id) = trimmed.parse::<u32>() {
        return Some(id);
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "console" => Some(1000),
        "console/nds" => Some(1010),
        "console/psp" => Some(1020),
        "console/wii" => Some(1030),
        "console/xbox" => Some(1040),
        "console/xbox 360" | "console/xbox360" => Some(1050),
        "console/wiiware" => Some(1060),
        "console/xbox 360 dlc" => Some(1070),
        "console/ps3" => Some(1080),
        "console/other" => Some(1090),
        "console/3ds" => Some(1110),
        "console/ps vita" | "console/psvita" => Some(1120),
        "console/wiiu" => Some(1130),
        "console/xbox one" => Some(1140),
        "console/ps4" => Some(1180),
        "movies" => Some(2000),
        "movies/foreign" => Some(2010),
        "movies/other" => Some(2020),
        "movies/sd" => Some(2030),
        "movies/hd" => Some(2040),
        "movies/uhd" => Some(2045),
        "movies/bluray" => Some(2050),
        "movies/3d" => Some(2060),
        "movies/dvd" => Some(2070),
        "movies/web-dl" => Some(2080),
        "audio" => Some(3000),
        "audio/mp3" => Some(3010),
        "audio/video" => Some(3020),
        "audio/audiobook" => Some(3030),
        "audio/lossless" => Some(3040),
        "audio/other" => Some(3050),
        "audio/foreign" => Some(3060),
        "pc" => Some(4000),
        "pc/0day" => Some(4010),
        "pc/iso" => Some(4020),
        "pc/mac" => Some(4030),
        "pc/mobile-other" => Some(4040),
        "pc/games" => Some(4050),
        "pc/mobile-ios" => Some(4060),
        "pc/mobile-android" => Some(4070),
        "tv" => Some(5000),
        "tv/web-dl" => Some(5010),
        "tv/foreign" => Some(5020),
        "tv/sd" => Some(5030),
        "tv/hd" => Some(5040),
        "tv/uhd" => Some(5045),
        "tv/other" => Some(5050),
        "tv/sport" => Some(5060),
        "tv/anime" => Some(5070),
        "tv/documentary" => Some(5080),
        "xxx" => Some(6000),
        "xxx/dvd" => Some(6010),
        "xxx/wmv" => Some(6020),
        "xxx/xvid" => Some(6030),
        "xxx/x264" => Some(6040),
        "xxx/uhd" => Some(6045),
        "xxx/pack" => Some(6050),
        "xxx/imageset" => Some(6060),
        "xxx/other" => Some(6070),
        "xxx/sd" => Some(6080),
        "xxx/web-dl" => Some(6090),
        "books" => Some(7000),
        "books/mags" => Some(7010),
        "books/ebook" => Some(7020),
        "books/comics" => Some(7030),
        "books/technical" => Some(7040),
        "books/other" => Some(7050),
        "books/foreign" => Some(7060),
        "other" => Some(8000),
        "other/misc" => Some(8010),
        "other/hashed" => Some(8020),
        _ => None,
    }
}

pub fn map_site_category_to_torznab(caps: &Caps, site_cat: &str) -> Vec<u32> {
    let target = site_cat.trim();
    if target.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();

    for mapping in &caps.categorymappings {
        if mapping.id.as_string().eq_ignore_ascii_case(target)
            && let Some(id) = category_name_to_id(&mapping.cat)
            && !out.contains(&id)
        {
            out.push(id);
        }
    }

    for (site_id, cat_name) in &caps.categories {
        if site_id.eq_ignore_ascii_case(target)
            && let Some(id) = category_name_to_id(cat_name)
            && !out.contains(&id)
        {
            out.push(id);
        }
    }

    if out.is_empty()
        && let Some(id) = category_name_to_id(target)
    {
        out.push(id);
    }

    out
}

pub fn map_torznab_categories_to_site(caps: &Caps, torznab_cats: &[u32]) -> Vec<String> {
    if torznab_cats.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();

    let matches_requested = |cat_id: u32| -> bool {
        torznab_cats.iter().any(|req| {
            *req == cat_id || (*req % 1000 == 0 && cat_id >= *req && cat_id < *req + 1000)
        })
    };

    for mapping in &caps.categorymappings {
        if let Some(cat_id) = category_name_to_id(&mapping.cat)
            && matches_requested(cat_id)
        {
            let site_id = mapping.id.as_string();
            if !out.contains(&site_id) {
                out.push(site_id);
            }
        }
    }

    for (site_id, cat_name) in &caps.categories {
        if let Some(cat_id) = category_name_to_id(cat_name)
            && matches_requested(cat_id)
            && !out.contains(site_id)
        {
            out.push(site_id.clone());
        }
    }

    out
}
