use rustarrr_domain::MediaKind;

#[derive(Debug, Clone, Copy)]
pub struct SyntheticCase {
    pub raw_title: &'static str,
    pub media_kind: MediaKind,
    pub tags: &'static [&'static str],
}

pub const RADARR_SYNTHETIC_CASES: &[SyntheticCase] = &[
    SyntheticCase {
        raw_title: "Dune.Part.Two.2024.IMAX.2160p.UHD.BluRay.Remux.HDR.DV.TrueHD.7.1.Atmos-FraMeSToR",
        media_kind: MediaKind::Movie,
        tags: &[
            "synthetic",
            "remux",
            "hdr_dv",
            "edition_imax",
            "audio_atmos",
        ],
    },
    SyntheticCase {
        raw_title: "The.Lord.of.the.Rings.The.Fellowship.of.the.Ring.2001.Extended.2160p.UHD.BluRay.x265.10bit.HDR.DTS-HD.MA.7.1-SWTYBLZ",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "edition_extended", "uhd_bluray", "x265_hdr"],
    },
    SyntheticCase {
        raw_title: "Blade.Runner.1982.Directors.Cut.1080p.BluRay.x264-SPARKS",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "edition_directors_cut", "bluray_1080p"],
    },
    SyntheticCase {
        raw_title: "Blade.Runner.2049.2017.2160p.BluRay.REMUX.HEVC.DTS-HD.MA.TrueHD.7.1.Atmos-FGT",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "year_in_title", "remux"],
    },
    SyntheticCase {
        raw_title: "2001.A.Space.Odyssey.1968.2160p.UHD.BluRay.x265.HDR-TERMINAL",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "year_in_title", "uhd_bluray"],
    },
    SyntheticCase {
        raw_title: "1917.2019.1080p.BluRay.x264.DTS-HD.MA.7.1-FGT",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "numeric_title", "year_in_title"],
    },
    SyntheticCase {
        raw_title: "300.2006.1080p.BluRay.x264-DON",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "numeric_title", "bluray_1080p"],
    },
    SyntheticCase {
        raw_title: "Kingdom.of.Heaven.2005.Directors.Cut.REMASTERED.1080p.BluRay.x264-AMIABLE",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "edition_directors_cut", "edition_remastered"],
    },
    SyntheticCase {
        raw_title: "Alien.1979.Theatrical.Cut.2160p.UHD.BluRay.x265-GROUP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "edition_theatrical"],
    },
    SyntheticCase {
        raw_title: "Apocalypse.Now.1979.Final.Cut.2160p.UHD.BluRay.REMUX.HDR.DV.TrueHD.7.1.Atmos-EPSiLON",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "edition_final_cut", "remux", "hdr_dv"],
    },
    SyntheticCase {
        raw_title: "Deadpool.2.2018.Super.Duper.Cut.UNRATED.1080p.BluRay.x264-SPARKS",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "edition_unrated"],
    },
    SyntheticCase {
        raw_title: "Parasite.2019.Criterion.Collection.1080p.BluRay.FLAC.5.1.x264-DON",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "edition_criterion", "audio_flac"],
    },
    SyntheticCase {
        raw_title: "Interstellar.2014.Open.Matte.1080p.WEB-DL.DD5.1.H.264-NTb",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "edition_open_matte", "webdl"],
    },
    SyntheticCase {
        raw_title: "Avatar.2009.Collectors.Extended.Edition.1080p.BluRay.x264-GROUP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "edition_extended"],
    },
    SyntheticCase {
        raw_title: "Oppenheimer.2023.2160p.UHD.BluRay.BR-DISK-BDP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "br_disk"],
    },
    SyntheticCase {
        raw_title: "Mad.Max.Fury.Road.2015.1080p.BluRay.AVC.TrueHD.7.1.BDMV-GRP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "br_disk"],
    },
    SyntheticCase {
        raw_title: "The.Matrix.1999.1080p.BluRay.PROPER.x264-SPARKS",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "revision_proper"],
    },
    SyntheticCase {
        raw_title: "Inception.2010.1080p.WEB-DL.REPACK.DDP5.1.H.264-CMRG",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "revision_repack"],
    },
    SyntheticCase {
        raw_title: "Arrival.2016.1080p.WEB-DL.REPACK2.DDP5.1.H.264-FLUX",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "revision_repack2"],
    },
    SyntheticCase {
        raw_title: "Tenet.2020.1080p.BluRay.REAL.PROPER.x264-GECKOS",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "revision_real_proper"],
    },
    SyntheticCase {
        raw_title: "Spider-Man.No.Way.Home.2021.2160p.MA.WEB-DL.DDP5.1.Atmos.DV.HDR10.H.265-CMRG",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "hyphenated_title", "webdl", "hdr_dv"],
    },
    SyntheticCase {
        raw_title: "Everything.Everywhere.All.at.Once.2022.1080p.AMZN.WEBRip.DDP5.1.x264-NTb",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "webrip"],
    },
    SyntheticCase {
        raw_title: "Poor.Things.2023.720p.WEBRip.x264.AAC-YTS.MX",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "webrip", "group_dotted"],
    },
    SyntheticCase {
        raw_title: "The.Batman.2022.1080p.BluRay.x264-D-Z0N3",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "group_dashed"],
    },
    SyntheticCase {
        raw_title: "Spirited Away (2001) [1080p] [BluRay] [5.1] [YTS.MX]",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "parenthesized_year", "group_bracketed"],
    },
    SyntheticCase {
        raw_title: "Your Name (2016) (1080p BluRay x265 HEVC 10bit AAC 5.1 Japanese) [QxR]",
        media_kind: MediaKind::Movie,
        tags: &[
            "synthetic",
            "parenthesized_year",
            "language_japanese",
            "group_bracketed",
        ],
    },
    SyntheticCase {
        raw_title: "Akira.1988.1080p.BluRay.DUAL.AUDIO.x264-GROUP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "language_dual"],
    },
    SyntheticCase {
        raw_title: "Amelie.2001.FRENCH.1080p.BluRay.x264-LOST",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "language_french", "cf_language"],
    },
    SyntheticCase {
        raw_title: "Intouchables.2011.TRUEFRENCH.1080p.BluRay.x264-FW",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "language_french", "cf_language"],
    },
    SyntheticCase {
        raw_title: "Anatomy.of.a.Fall.2023.VOSTFR.1080p.WEB-DL.DDP5.1.H.264-FW",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "cf_vostfr"],
    },
    SyntheticCase {
        raw_title: "Portrait.of.a.Lady.on.Fire.2019.SUBFRENCH.720p.BluRay.x264-GROUP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "cf_subfrench"],
    },
    SyntheticCase {
        raw_title: "The.Lives.of.Others.2006.GERMAN.1080p.BluRay.x264-GRP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "language_german"],
    },
    SyntheticCase {
        raw_title: "Pan.Labyrinth.2006.SPANISH.1080p.BluRay.x264-GRP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "language_spanish"],
    },
    SyntheticCase {
        raw_title: "Oldboy.2003.KOREAN.1080p.BluRay.REMUX.AVC.DTS-HD.MA.5.1-EPSiLON",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "language_korean", "remux"],
    },
    SyntheticCase {
        raw_title: "Cinema.Paradiso.1988.ITALIAN.1080p.BluRay.x264-GRP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "language_italian"],
    },
    SyntheticCase {
        raw_title: "Bad.Genius.2017.THAI.1080p.WEB-DL.DD5.1.H.264-GRP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "language_thai"],
    },
    SyntheticCase {
        raw_title: "RRR.2022.HINDI.1080p.NF.WEB-DL.DDP5.1.Atmos.H.264-GRP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "language_hindi"],
    },
    SyntheticCase {
        raw_title: "Another.Round.2020.DANISH.1080p.BluRay.x264-GRP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "language_danish"],
    },
    SyntheticCase {
        raw_title: "The.Worst.Person.in.the.World.2021.NORWEGIAN.1080p.BluRay.x264-GRP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "language_norwegian"],
    },
    SyntheticCase {
        raw_title: "Stalker.1979.RUSSIAN.1080p.BluRay.x264-GRP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "language_russian"],
    },
    SyntheticCase {
        raw_title: "Drive.My.Car.2021.MULTI.1080p.BluRay.x264-FHD",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "language_multi"],
    },
    SyntheticCase {
        raw_title: "Synthetic.Test.Film.2024.HDTV.x264-LOL",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "source_only_hdtv"],
    },
    SyntheticCase {
        raw_title: "Synthetic.Test.Film.2024.720p.HDTV.x264-DIMENSION",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "hdtv_720p"],
    },
    SyntheticCase {
        raw_title: "Synthetic.Test.Film.2024.1080p.HDTV.x264-GROUP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "hdtv_1080p"],
    },
    SyntheticCase {
        raw_title: "Synthetic.Test.Film.2024.DVDRip.XviD-GROUP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "dvd"],
    },
    SyntheticCase {
        raw_title: "Synthetic.Test.Film.2024.DVDSCR.x264-GROUP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "dvdscr"],
    },
    SyntheticCase {
        raw_title: "Synthetic.Test.Film.2024.576p.BluRay.x264-GROUP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "res_576p"],
    },
    SyntheticCase {
        raw_title: "Synthetic.Test.Film.2024.480p.WEB-DL.x264-GROUP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "res_480p"],
    },
    SyntheticCase {
        raw_title: "Synthetic.Test.Film.2024.HDCAM.720p.x264-GROUP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "cam"],
    },
    SyntheticCase {
        raw_title: "Synthetic.Test.Film.2024.TELESYNC.x264-GROUP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "telesync"],
    },
    SyntheticCase {
        raw_title: "Synthetic.Test.Film.2024.TELECINE.x264-GROUP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "telecine"],
    },
    SyntheticCase {
        raw_title: "Synthetic.Test.Film.2024.WORKPRINT.x264-GROUP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "workprint"],
    },
    SyntheticCase {
        raw_title: "Synthetic.Test.Film.2024.4K.WEB-DL.AV1.10bit.DDP5.1-GROUP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "res_4k", "codec_av1"],
    },
    SyntheticCase {
        raw_title: "Synthetic.Test.Film.2024.2160p.DSNP.WEB-DL.DDP5.1.Atmos.DoVi.HDR10+.H.265-FLUX",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "hdr_dv", "webdl"],
    },
    SyntheticCase {
        raw_title: "Synthetic.Test.Film.2024.1080p.BluRay.x264",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "no_release_group"],
    },
    SyntheticCase {
        raw_title: "Oceans.Eleven.2001.1080p.BluRay.x264-CLASSiC",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "standard"],
    },
    SyntheticCase {
        raw_title: "Mission.Impossible.Dead.Reckoning.Part.One.2023.2160p.WEB-DL.DDP5.1.Atmos.DV.H.265-CMRG",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "long_title", "hdr_dv"],
    },
    SyntheticCase {
        raw_title: "The.Godfather.Part.II.1974.1080p.BluRay.REMUX.AVC.TrueHD.5.1-EPSiLON",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "roman_numeral", "remux"],
    },
    SyntheticCase {
        raw_title: "Se7en.1995.REMASTERED.1080p.BluRay.x264-DON",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "alphanumeric_title", "edition_remastered"],
    },
    SyntheticCase {
        raw_title: "WALL-E.2008.2160p.UHD.BluRay.x265.10bit.HDR.TrueHD.7.1.Atmos-SWTYBLZ",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "hyphenated_title", "uhd_bluray"],
    },
    SyntheticCase {
        raw_title: "Nonexistent.Synthetic.Film.2024.VOSTFR.1080p.WEB-DL.H264-GROUP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "cf_vostfr"],
    },
    SyntheticCase {
        raw_title: "Nonexistent.Synthetic.Film.2024.1080p.BluRay.x264-GROUP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "standard"],
    },
    SyntheticCase {
        raw_title: "Nonexistent.Synthetic.Film.2024.CAM.XviD-GROUP",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "cam"],
    },
    SyntheticCase {
        raw_title: "Dr.Strangelove.1964.Criterion.1080p.BluRay.x264-DON",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "abbreviation_title", "edition_criterion"],
    },
    SyntheticCase {
        raw_title: "Everything.Good.2024.1080p.NF.WEB-DL.DDP5.1.H.264-NTb.mkv",
        media_kind: MediaKind::Movie,
        tags: &["synthetic", "file_extension"],
    },
];

pub const SONARR_SYNTHETIC_CASES: &[SyntheticCase] = &[
    SyntheticCase {
        raw_title: "Breaking.Bad.S01E01.1080p.BluRay.x264-ROVERS",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "single_episode", "bluray_1080p"],
    },
    SyntheticCase {
        raw_title: "Severance.S02E05.2160p.ATVP.WEB-DL.DDP5.1.Atmos.DV.HDR.H.265-FLUX",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "single_episode", "uhd_webdl", "hdr_dv"],
    },
    SyntheticCase {
        raw_title: "The.Bear.S03E01E02.1080p.HULU.WEB-DL.DDP5.1.H.264-NTb",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "multi_episode"],
    },
    SyntheticCase {
        raw_title: "The.Bear.S03E01-E03.1080p.WEB-DL.DDP5.1.H.264-NTb",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "multi_episode_range"],
    },
    SyntheticCase {
        raw_title: "The.Bear.S03E01-02.720p.WEBRip.x264-GRP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "multi_episode_range"],
    },
    SyntheticCase {
        raw_title: "The.Bear.S03E01E02E03.1080p.WEB-DL.DDP5.1.H.264-FLUX",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "multi_episode"],
    },
    SyntheticCase {
        raw_title: "Lost.1x01.720p.BluRay.x264-GRP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "x_notation", "single_episode"],
    },
    SyntheticCase {
        raw_title: "Lost.1x01-02.720p.BluRay.x264-GRP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "x_notation", "multi_episode_range"],
    },
    SyntheticCase {
        raw_title: "Breaking.Bad.S01.1080p.BluRay.x264-GRP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "season_pack"],
    },
    SyntheticCase {
        raw_title: "Breaking.Bad.S01.COMPLETE.1080p.BluRay.REMUX.AVC.DTS-HD.MA.5.1-EPSiLON",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "season_pack", "remux"],
    },
    SyntheticCase {
        raw_title: "The.Wire.Season.1.1080p.BluRay.x265-GRP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "season_pack_word"],
    },
    SyntheticCase {
        raw_title: "The.Wire.Season.02.Complete.720p.WEB-DL.DD5.1.H.264-NTb",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "season_pack_word"],
    },
    SyntheticCase {
        raw_title: "Game.of.Thrones.S01.2160p.UHD.BluRay.Remux.HDR.DV.TrueHD.7.1.Atmos-FraMeSToR",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "season_pack", "remux_2160p", "hdr_dv"],
    },
    SyntheticCase {
        raw_title: "Stranger.Things.S04.Part.1.1080p.NF.WEB-DL.DDP5.1.Atmos.H.264-NTb",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "partial_season"],
    },
    SyntheticCase {
        raw_title: "Doctor.Who.2005.S01E01.1080p.BluRay.x264-SHORTBREHD",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "series_year_disambig"],
    },
    SyntheticCase {
        raw_title: "Shogun.2024.S01E01.1080p.DSNP.WEB-DL.DDP5.1.H.264-NTb",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "series_year_disambig"],
    },
    SyntheticCase {
        raw_title: "The.Flash.2014.S01E05.720p.HDTV.x264-DIMENSION",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "series_year_disambig", "hdtv_720p"],
    },
    SyntheticCase {
        raw_title: "Battlestar.Galactica.2003.S01E01.1080p.BluRay.x264-GRP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "series_year_disambig"],
    },
    SyntheticCase {
        raw_title: "Fallout (2024) S01E01 2160p AMZN WEB-DL DDP5.1 Atmos H.265-FLUX",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "series_year_disambig", "parenthesized_year"],
    },
    SyntheticCase {
        raw_title: "The.Daily.Show.2024.05.14.1080p.WEB.H264-GRP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "daily_show"],
    },
    SyntheticCase {
        raw_title: "Late.Night.2024-11-03.720p.HDTV.x264-GRP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "daily_show_dashed"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E04.HDTV.x264-LOL",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "source_only_hdtv"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E04.WEB-DL.x264-GRP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "source_only_webdl"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E04.WEBRip.x264-GRP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "source_only_webrip"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E04.BluRay.x264-GRP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "source_only_bluray"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E04.DVDRip.XviD-GRP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "source_only_dvd"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E04.1080p.HDTV.PROPER.x264-DIMENSION",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "revision_proper"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E04.1080p.WEB-DL.REPACK.DDP5.1.H.264-NTb",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "revision_repack"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E04.1080p.WEB-DL.REPACK2.DDP5.1.H.264-FLUX",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "revision_repack2"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E04.1080p.BluRay.REAL.PROPER.x264-DEMAND",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "revision_real_proper"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E04.1080i.HDTV.MPEG2-GRP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "raw_hd"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E00.1080p.WEB-DL.DDP5.1.H.264-NTb",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "special_episode"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S00E01.1080p.BluRay.x264-GRP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "special_season"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E01.1080p.WEB-DL.DDP5.1.H.264-D-Z0N3",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "group_dashed"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E01.1080p.WEB.H264-CAKES",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "web_source"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E01.1080p.WEBRip.x265-MeGusta",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "webrip"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E01.2160p.BluRay.Remux.HDR.TrueHD.7.1.Atmos-FraMeSToR",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "remux_2160p"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E01.1080p.BluRay.Remux.AVC.DTS-HD.MA.5.1-EPSiLON",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "remux_1080p"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E01.FRENCH.1080p.WEB-DL.H264-FW",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "language_french"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E01.VOSTFR.1080p.WEB-DL.H264-FW",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "cf_vostfr"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E01.GERMAN.1080p.WEB-DL.H264-GRP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "language_german"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E01.MULTI.1080p.BluRay.x264-GRP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "language_multi"],
    },
    SyntheticCase {
        raw_title: "Some.Show.S01E01.1080p.WEB-DL.H264",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "no_release_group"],
    },
    SyntheticCase {
        raw_title: "The.100.S07E16.1080p.WEB-DL.DD5.1.H.264-NTb",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "numeric_title"],
    },
    SyntheticCase {
        raw_title: "9-1-1.S07E01.1080p.WEB.H264-CAKES",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "hyphenated_numeric_title"],
    },
    SyntheticCase {
        raw_title: "Mr.Robot.S04E13.1080p.AMZN.WEB-DL.DDP5.1.H.264-NTb",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "abbreviation_title"],
    },
    SyntheticCase {
        raw_title: "Agents.of.S.H.I.E.L.D.S07E13.1080p.WEB.H264-GRP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "dotted_acronym_title"],
    },
    SyntheticCase {
        raw_title: "[SubsPlease] Sousou no Frieren - 01 (1080p) [F02B9CEE].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_res_only", "anime_absolute"],
    },
    SyntheticCase {
        raw_title: "[SubsPlease] Sousou no Frieren - 28 (1080p) [ABCDEF12].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_res_only", "anime_absolute"],
    },
    SyntheticCase {
        raw_title: "[SubsPlease] Sousou no Frieren - 01v2 (1080p) [12345678].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_res_only", "anime_v2"],
    },
    SyntheticCase {
        raw_title: "[Erai-raws] Dungeon Meshi - 12 [720p][Multiple Subtitle].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_res_only", "anime_absolute"],
    },
    SyntheticCase {
        raw_title: "[Erai-raws] Dungeon Meshi - 01 [1080p][CR][WEB-DL][Multiple Subtitle].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_webdl", "anime_absolute"],
    },
    SyntheticCase {
        raw_title: "[Judas] Jujutsu Kaisen - S02E05 [1080p][HEVC x265 10bit][Multi-Subs].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_res_only", "anime_seasonal"],
    },
    SyntheticCase {
        raw_title: "[EMBER] Attack on Titan - 87 [1080p] [HEVC].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_res_only", "anime_absolute"],
    },
    SyntheticCase {
        raw_title: "[VARYG] Solo Leveling - S02E01 (1080p CR WEB-DL AAC 2.0 H.264) [11223344].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_webdl", "anime_seasonal"],
    },
    SyntheticCase {
        raw_title: "[ToonsHub] Solo Leveling S02E01 1080p CR WEB-DL AAC2.0 H.264.mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_webdl", "anime_seasonal"],
    },
    SyntheticCase {
        raw_title: "[ToonsHub] Dandadan S01E01 1080p BILI WEB-DL AAC2.0 H.264.mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_webdl", "cf_bilibili"],
    },
    SyntheticCase {
        raw_title: "[Group] Nonexistent Synthetic Anime - S01E01 (1080p BILIBILI WEB-DL H.264).mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_webdl", "cf_bilibili"],
    },
    SyntheticCase {
        raw_title: "[SubsPlease] Nonexistent Synthetic Anime - 01 (1080p) Japanese Sub [ABCDEF01].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_res_only", "cf_japanese_sub"],
    },
    SyntheticCase {
        raw_title: "[Group] Nonexistent Synthetic Anime - S01E02 [1080p WEB-DL] Japanese Subs.mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_webdl", "cf_japanese_sub"],
    },
    SyntheticCase {
        raw_title: "[Group] Nonexistent Synthetic Anime - S01E03 [1080p WEB-DL] VOSTFR.mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_webdl", "cf_vostfr"],
    },
    SyntheticCase {
        raw_title: "[Judas] Vinland Saga - S01 (01-24) [1080p][HEVC x265 10bit][Dual-Audio][Multi-Subs]",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_batch", "anime_res_only"],
    },
    SyntheticCase {
        raw_title: "[MTBB] Mob Psycho 100 - 01-12 (BD 1080p) [Batch]",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_batch", "anime_bluray"],
    },
    SyntheticCase {
        raw_title: "[ Beatrice-Raws ] Fullmetal Alchemist Brotherhood [BDRip 1920x1080 x264 FLAC]",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_bluray", "anime_pack"],
    },
    SyntheticCase {
        raw_title: "[ReinForce] Cowboy Bebop - 01 (BDRip 1920x1080 x264 FLAC).mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_bluray", "anime_absolute"],
    },
    SyntheticCase {
        raw_title: "[SubsPlease] One Piece - 1122 (1080p) [99887766].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_res_only", "anime_4digit_abs"],
    },
    SyntheticCase {
        raw_title: "[SubsPlease] One Piece - 1122 (480p) [99887766].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_res_only", "res_480p"],
    },
    SyntheticCase {
        raw_title: "[SubsPlease] One Piece - 1122 (720p) [99887766].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_res_only", "res_720p"],
    },
    SyntheticCase {
        raw_title: "Frieren.Beyond.Journeys.End.S01E01E02.1080p.WEB-DL.DDP2.0.H.264-VARYG",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_scene_multi"],
    },
    SyntheticCase {
        raw_title: "Frieren.Beyond.Journeys.End.S01.1080p.BluRay.REMUX.AVC.FLAC.2.0-GROUP",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_season_pack", "remux_1080p"],
    },
    SyntheticCase {
        raw_title: "[GJM] Kaguya-sama - Love is War - 01 [1080p][BluRay].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_dashed_title", "anime_bluray"],
    },
    SyntheticCase {
        raw_title: "[Commie] Steins;Gate - 01 [BD 720p AAC] [DEADBEEF].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_semicolon_title", "anime_bluray"],
    },
    SyntheticCase {
        raw_title: "[HorribleSubs] Hunter x Hunter - 148 [1080p].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_res_only", "anime_x_in_title"],
    },
    SyntheticCase {
        raw_title: "[Erai-raws] 86 - Eighty Six - 01 [1080p][Multiple Subtitle].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_res_only", "anime_numeric_title"],
    },
    SyntheticCase {
        raw_title: "[SubsPlease] Re Zero kara Hajimeru Isekai Seikatsu - 50 (1080p) [CAFEBABE].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_res_only", "anime_absolute"],
    },
    SyntheticCase {
        raw_title: "[ASW] Oshi no Ko - 01 [1080p HEVC x265 10Bit][AAC].mkv",
        media_kind: MediaKind::Anime,
        tags: &["synthetic", "anime_res_only", "x265"],
    },
    SyntheticCase {
        raw_title: "Nonexistent.Synthetic.Show.S01E01.1080p.WEB-DL.H264-GROUP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "standard"],
    },
    SyntheticCase {
        raw_title: "Nonexistent.Synthetic.Show.S01E01.480p.HDTV.x264-GROUP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "res_480p"],
    },
    SyntheticCase {
        raw_title: "Nonexistent.Synthetic.Show.S01E01.2160p.WEB-DL.DDP5.1.H.265-GROUP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "uhd_webdl"],
    },
    SyntheticCase {
        raw_title: "Nonexistent.Synthetic.Show.S01E01.1080p.Bluray.Remux.AVC.DTS-HD.MA.5.1-GROUP",
        media_kind: MediaKind::Series,
        tags: &["synthetic", "remux_1080p"],
    },
];

#[derive(Debug, Clone, Copy)]
pub struct PolicyProbe {
    pub raw_title: &'static str,
    pub original_language: &'static str,
}

pub const POLICY_RADARR_PROBES: &[PolicyProbe] = &[
    PolicyProbe {
        raw_title: "Nonexistent.Synthetic.Film.2024.1080p.BluRay.x264-GROUP",
        original_language: "English",
    },
    PolicyProbe {
        raw_title: "Nonexistent.Synthetic.Film.2024.1080p.WEB-DL.DDP5.1.H.264-GROUP",
        original_language: "English",
    },
    PolicyProbe {
        raw_title: "Nonexistent.Synthetic.Film.2024.2160p.UHD.BluRay.Remux.HDR.DV.TrueHD.7.1.Atmos-GROUP",
        original_language: "English",
    },
    PolicyProbe {
        raw_title: "Nonexistent.Synthetic.Film.2024.VOSTFR.1080p.WEB-DL.H264-GROUP",
        original_language: "English",
    },
    PolicyProbe {
        raw_title: "Nonexistent.Synthetic.Film.2024.SUBFRENCH.1080p.BluRay.x264-GROUP",
        original_language: "English",
    },
    PolicyProbe {
        raw_title: "Nonexistent.Synthetic.Film.2024.FRENCH.1080p.BluRay.x264-GROUP",
        original_language: "English",
    },
    PolicyProbe {
        raw_title: "Nonexistent.Synthetic.Film.2024.720p.HDTV.x264-GROUP",
        original_language: "English",
    },
    PolicyProbe {
        raw_title: "Nonexistent.Synthetic.Film.2024.CAM.XviD-GROUP",
        original_language: "English",
    },
    PolicyProbe {
        raw_title: "Nonexistent.Synthetic.Film.2024.DVDRip.XviD-GROUP",
        original_language: "English",
    },
];

pub const POLICY_SONARR_PROBES: &[PolicyProbe] = &[
    PolicyProbe {
        raw_title: "Nonexistent.Synthetic.Show.S01E01.1080p.WEB-DL.DDP5.1.H.264-GROUP",
        original_language: "English",
    },
    PolicyProbe {
        raw_title: "Nonexistent.Synthetic.Show.S01E01.1080p.BluRay.x264-GROUP",
        original_language: "English",
    },
    PolicyProbe {
        raw_title: "Nonexistent.Synthetic.Show.S01E01.1080p.BluRay.Remux.AVC.DTS-HD.MA.5.1-GROUP",
        original_language: "English",
    },
    PolicyProbe {
        raw_title: "Nonexistent.Synthetic.Show.S01E01.2160p.WEB-DL.DDP5.1.H.265-GROUP",
        original_language: "English",
    },
    PolicyProbe {
        raw_title: "Nonexistent.Synthetic.Show.S01E01.HDTV.x264-GROUP",
        original_language: "English",
    },
    PolicyProbe {
        raw_title: "Nonexistent.Synthetic.Show.S01E01.FRENCH.1080p.WEB-DL.H264-GROUP",
        original_language: "English",
    },
    PolicyProbe {
        raw_title: "Nonexistent.Synthetic.Show.S01E01.VOSTFR.1080p.WEB-DL.H264-GROUP",
        original_language: "English",
    },
    PolicyProbe {
        raw_title: "[SubsPlease] Nonexistent Synthetic Anime - 01 (1080p) [ABCDEF01].mkv",
        original_language: "Japanese",
    },
    PolicyProbe {
        raw_title: "[SubsPlease] Nonexistent Synthetic Anime - 01 (1080p) Japanese Sub [ABCDEF01].mkv",
        original_language: "Japanese",
    },
    PolicyProbe {
        raw_title: "[Group] Nonexistent Synthetic Anime - S01E02 [1080p WEB-DL] Japanese Subs.mkv",
        original_language: "Japanese",
    },
    PolicyProbe {
        raw_title: "[ToonsHub] Nonexistent Synthetic Anime S01E01 1080p BILI WEB-DL AAC2.0 H.264.mkv",
        original_language: "Japanese",
    },
    PolicyProbe {
        raw_title: "[Group] Nonexistent Synthetic Anime - S01E01 (1080p BILIBILI WEB-DL H.264).mkv",
        original_language: "Japanese",
    },
    PolicyProbe {
        raw_title: "[SubsPlease] Nonexistent Synthetic Anime - 01 (480p) [ABCDEF01].mkv",
        original_language: "Japanese",
    },
];
