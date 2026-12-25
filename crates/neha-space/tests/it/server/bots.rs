//! Bot picture validation: d20 bounds and the built-in avatar catalogue.
//!
//! Wire shapes and engine tags are covered at their owning layer in
//! `neha::surface::tests`; create/update persistence and the older-client
//! gummy-to-dice projection are covered by `commands::bots` and
//! `server::socket` unit tests.

use std::collections::BTreeSet;

use neha::surface::{
    BotPicture, BotPictureColour, CatCoatsId, CatEarsId, GrokbotGaze, GrokbotShape, GummyMaterial,
    PixelGuildCompanion, PixelGuildVariant,
};
fn wire_names<T: serde::Serialize + Copy>(values: &[T]) -> BTreeSet<String> {
    values
        .iter()
        .map(|value| {
            serde_json::to_value(value)
                .unwrap()
                .as_str()
                .expect("a catalogue name is a wire string")
                .to_owned()
        })
        .collect()
}

fn assert_catalogue<T: serde::Serialize + Copy>(values: &[T], expected: &[&str]) {
    let names = wire_names(values);
    assert_eq!(
        names,
        expected.iter().map(|name| (*name).to_owned()).collect(),
        "the avatar catalogue enumerates exactly its entries"
    );
    assert_eq!(
        names.len(),
        values.len(),
        "no avatar catalogue entry repeats"
    );
}

#[test]
fn every_bot_picture_engine_enumerates_its_catalogue_and_enforces_d20_bounds() {
    assert_catalogue(
        &GummyMaterial::ALL,
        &["raspberry", "sea_salt", "galaxy", "lime", "amber", "peach"],
    );
    assert_catalogue(
        &BotPictureColour::ALL,
        &[
            "black", "blue", "brown", "cyan", "gray", "green", "magenta", "orange", "red",
            "violet", "yellow",
        ],
    );
    assert_catalogue(
        &GrokbotShape::ALL,
        &[
            "blob", "pebble", "squircle", "tablet", "wedge", "hex", "cloud", "teardrop",
        ],
    );
    assert_catalogue(&GrokbotGaze::ALL, &["up", "left"]);
    assert_catalogue(
        &CatEarsId::ALL,
        &[
            "listen", "side", "grin", "wink", "perch", "hello", "nap", "wonder",
        ],
    );
    assert_catalogue(
        &CatCoatsId::ALL,
        &[
            "calico",
            "tuxedo",
            "marmalade",
            "siamese",
            "silver",
            "peach",
            "butter",
            "snow",
        ],
    );
    assert_catalogue(
        &PixelGuildCompanion::ALL,
        &[
            "die",
            "cat",
            "kingfisher",
            "mage",
            "botanist",
            "tinker",
            "ghost",
            "rabbit",
            "crafter",
            "bear",
            "owl",
            "dragon",
            "penguin",
            "jelly",
            "fox",
            "shroom",
        ],
    );
    assert_catalogue(&PixelGuildVariant::ALL, &["a", "b"]);

    let mut pictures = vec![BotPicture::Vermilion];
    for material in GummyMaterial::ALL {
        pictures.push(BotPicture::Gummy { material });
    }
    for colour in BotPictureColour::ALL {
        pictures.push(BotPicture::Dice { colour, value: 20 });
    }
    for value in 1..20 {
        pictures.push(BotPicture::Dice {
            colour: BotPictureColour::Violet,
            value,
        });
    }
    for shape in GrokbotShape::ALL {
        pictures.push(BotPicture::Grokbot {
            shape,
            gaze: GrokbotGaze::Left,
            colour: BotPictureColour::Blue,
        });
    }
    for gaze in GrokbotGaze::ALL {
        pictures.push(BotPicture::Grokbot {
            shape: GrokbotShape::Cloud,
            gaze,
            colour: BotPictureColour::Red,
        });
    }
    for colour in BotPictureColour::ALL {
        pictures.push(BotPicture::Grokbot {
            shape: GrokbotShape::Blob,
            gaze: GrokbotGaze::Up,
            colour,
        });
    }
    for cat in CatEarsId::ALL {
        for colour in BotPictureColour::ALL {
            pictures.push(BotPicture::CatEars { cat, colour });
        }
    }
    for cat in CatCoatsId::ALL {
        pictures.push(BotPicture::CatCoats { cat });
    }
    for companion in PixelGuildCompanion::ALL {
        for variant in PixelGuildVariant::ALL {
            pictures.push(BotPicture::PixelGuild { companion, variant });
        }
    }

    let mut engines = BTreeSet::new();
    let mut encoded_pictures = BTreeSet::new();
    for picture in &pictures {
        assert!(
            picture.validate().is_ok(),
            "a built-in avatar is valid: {picture:?}"
        );
        let encoded = serde_json::to_value(picture).unwrap();
        let engine = encoded["engine"]
            .as_str()
            .expect("a picture carries its engine tag")
            .to_owned();
        engines.insert(engine);
        assert!(
            encoded_pictures.insert(encoded.to_string()),
            "the engine catalogue generated a duplicate picture: {encoded}"
        );
        let decoded: BotPicture = serde_json::from_value(encoded.clone()).unwrap();
        assert_eq!(&decoded, picture, "a picture round trips: {encoded}");
    }
    assert_eq!(
        engines,
        BTreeSet::from([
            "vermilion".to_owned(),
            "gummy".to_owned(),
            "dice".to_owned(),
            "grokbot".to_owned(),
            "cat_ears".to_owned(),
            "cat_coats".to_owned(),
            "pixel_guild".to_owned(),
        ]),
        "every built-in engine is enumerated"
    );

    for value in 1..=20u8 {
        assert!(
            BotPicture::Dice {
                colour: BotPictureColour::Violet,
                value,
            }
            .validate()
            .is_ok(),
            "a d20 result of {value} is a face"
        );
    }
    for value in [0, 21] {
        assert!(
            BotPicture::Dice {
                colour: BotPictureColour::Violet,
                value,
            }
            .validate()
            .is_err(),
            "a d20 result of {value} is not a face"
        );
    }
}
