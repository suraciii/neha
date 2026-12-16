//! Bot creation, pictures, and listing.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_created_bot_keeps_the_chosen_picture() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            working_dir: None,
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: Some(neha::surface::BotPicture::Dice {
                colour: neha::surface::BotPictureColour::Violet,
                value: 20,
            }),

            instructions: None,
        }),
    )
    .await;

    assert_eq!(
        created["bot"]["picture"],
        serde_json::json!({"engine": "dice", "colour": "violet", "value": 20})
    );
    let listed = command(&mut socket, Id::new(), CommandCall::BotList).await;
    let scout = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "Scout")
        .expect("Scout is listed");
    assert_eq!(
        scout["picture"],
        serde_json::json!({"engine": "dice", "colour": "violet", "value": 20})
    );
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_created_without_a_picture_gets_a_persisted_gummy_die() {
    let (_dir, running, invite) = running().await;
    let (mut legacy_socket, token) = admin(&running, &invite).await;
    let mut socket = open_socket_with(
        &running,
        &token,
        &[neha::surface::BOT_PICTURE_GUMMY_CAPABILITY],
    )
    .await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            working_dir: None,
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let picture = &created["bot"]["picture"];
    assert_eq!(
        picture["engine"],
        serde_json::json!("gummy"),
        "the Space defaults to the gummy engine: {picture}"
    );
    let material = picture["material"]
        .as_str()
        .expect("the Space stores a gummy material");
    assert!(
        matches!(
            material,
            "raspberry" | "sea_salt" | "galaxy" | "lime" | "amber" | "peach"
        ),
        "unexpected gummy material: {material}"
    );

    let listed = command(&mut socket, Id::new(), CommandCall::BotList).await;
    let scout = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["id"] == created["bot"]["id"])
        .expect("Scout is listed");
    assert_eq!(scout["picture"], *picture, "the result survives the list");

    // An older client without `bot_picture_gummy` reads the same Bot as a
    // compatible dice picture instead of the closed `gummy` variant.
    let legacy_listed = command(&mut legacy_socket, Id::new(), CommandCall::BotList).await;
    let legacy_scout = legacy_listed
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["id"] == created["bot"]["id"])
        .expect("Scout is listed for legacy client");
    assert_eq!(legacy_scout["picture"]["engine"], serde_json::json!("dice"));
    assert_eq!(legacy_scout["picture"]["value"], serde_json::json!(1));

    legacy_socket.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_picture_result_outside_the_d20_is_refused() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    for value in [0, 21] {
        let refused = try_command(
            &mut socket,
            Id::new(),
            CommandCall::BotCreate(BotCreate {
                working_dir: None,
                description: None,
                name: "Scout".to_owned(),
                computer: None,
                thinking: None,
                model: None,
                picture: Some(neha::surface::BotPicture::Dice {
                    colour: neha::surface::BotPictureColour::Violet,
                    value,
                }),

                instructions: None,
            }),
        )
        .await;
        assert!(
            matches!(refused, Err((ErrorCode::InvalidArgument, _))),
            "a d20 result of {value} is not a face"
        );
    }
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_can_create_and_switch_to_a_grokbot_picture() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    // Create a Bot directly with a Grok Bot picture.
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            working_dir: None,
            description: None,
            name: "Grok".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: Some(neha::surface::BotPicture::Grokbot {
                shape: neha::surface::GrokbotShape::Cloud,
                gaze: neha::surface::GrokbotGaze::Left,
                colour: neha::surface::BotPictureColour::Blue,
            }),
            instructions: None,
        }),
    )
    .await;

    assert_eq!(
        created["bot"]["picture"],
        serde_json::json!({
            "engine": "grokbot",
            "shape": "cloud",
            "gaze": "left",
            "colour": "blue"
        })
    );

    // Create a default Bot on a baseline socket (without `bot_picture_gummy`,
    // so it reads back as compatible dice) and switch it to Grok Bot via bot_update.
    let default_bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            working_dir: None,
            description: None,
            name: "Switch".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await;
    assert_eq!(
        default_bot["bot"]["picture"]["engine"],
        serde_json::json!("dice")
    );
    let bot_id: Id = serde_json::from_value(default_bot["bot"]["id"].clone()).unwrap();

    let updated = command(
        &mut socket,
        Id::new(),
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            working_dir: None,
            clear_working_dir: false,
            description: None,
            clear_description: false,
            bot: bot_id,
            name: None,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,
            model: None,
            thinking: None,
            reset_model: false,
            reset_thinking: false,
            picture: Some(neha::surface::BotPicture::Grokbot {
                shape: neha::surface::GrokbotShape::Teardrop,
                gaze: neha::surface::GrokbotGaze::Up,
                colour: neha::surface::BotPictureColour::Orange,
            }),
            response_mode: None,
            manage_bots: None,
            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;

    let expected = serde_json::json!({
        "engine": "grokbot",
        "shape": "teardrop",
        "gaze": "up",
        "colour": "orange"
    });
    assert_eq!(updated["picture"], expected);

    let listed = command(&mut socket, Id::new(), CommandCall::BotList).await;
    let switched = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == default_bot["bot"]["id"])
        .expect("Switch is listed");
    assert_eq!(switched["picture"], expected);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_can_create_and_switch_between_cat_engines() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;

    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            working_dir: None,
            description: None,
            name: "Mochi".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: Some(neha::surface::BotPicture::CatCoats {
                cat: neha::surface::CatCoatsId::Calico,
            }),
            instructions: None,
        }),
    )
    .await;
    assert_eq!(
        created["bot"]["picture"],
        serde_json::json!({ "engine": "cat_coats", "cat": "calico" })
    );
    let bot_id: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();

    let updated = command(
        &mut socket,
        Id::new(),
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            working_dir: None,
            clear_working_dir: false,
            description: None,
            clear_description: false,
            bot: bot_id,
            name: None,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,
            model: None,
            thinking: None,
            reset_model: false,
            reset_thinking: false,
            picture: Some(neha::surface::BotPicture::CatEars {
                cat: neha::surface::CatEarsId::Wink,
                colour: neha::surface::BotPictureColour::Magenta,
            }),
            response_mode: None,
            manage_bots: None,
            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    let expected = serde_json::json!({
        "engine": "cat_ears",
        "cat": "wink",
        "colour": "magenta"
    });
    assert_eq!(updated["picture"], expected);

    let listed = command(&mut socket, Id::new(), CommandCall::BotList).await;
    let mochi = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == created["bot"]["id"])
        .expect("Mochi is listed");
    assert_eq!(mochi["picture"], expected);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_can_create_and_update_a_pixel_guild_picture() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;

    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            working_dir: None,
            description: None,
            name: "Guild".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: Some(neha::surface::BotPicture::PixelGuild {
                companion: neha::surface::PixelGuildCompanion::Dragon,
                variant: neha::surface::PixelGuildVariant::A,
            }),
            instructions: None,
        }),
    )
    .await;
    assert_eq!(
        created["bot"]["picture"],
        serde_json::json!({ "engine": "pixel_guild", "companion": "dragon", "variant": "a" })
    );
    let bot_id: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();

    let updated = command(
        &mut socket,
        Id::new(),
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            working_dir: None,
            clear_working_dir: false,
            description: None,
            clear_description: false,
            bot: bot_id,
            name: None,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,
            model: None,
            thinking: None,
            reset_model: false,
            reset_thinking: false,
            picture: Some(neha::surface::BotPicture::PixelGuild {
                companion: neha::surface::PixelGuildCompanion::Fox,
                variant: neha::surface::PixelGuildVariant::B,
            }),
            response_mode: None,
            manage_bots: None,
            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    let expected = serde_json::json!({
        "engine": "pixel_guild",
        "companion": "fox",
        "variant": "b"
    });
    assert_eq!(updated["picture"], expected);

    let listed = command(&mut socket, Id::new(), CommandCall::BotList).await;
    let guild = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == created["bot"]["id"])
        .expect("Guild is listed");
    assert_eq!(guild["picture"], expected);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_can_create_and_update_a_gummy_picture() {
    let (_dir, running, invite) = running().await;
    let (mut legacy_socket, token) = admin(&running, &invite).await;
    let mut socket = open_socket_with(
        &running,
        &token,
        &[neha::surface::BOT_PICTURE_GUMMY_CAPABILITY],
    )
    .await;

    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            working_dir: None,
            description: None,
            name: "Amber".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: Some(neha::surface::BotPicture::Gummy {
                material: neha::surface::GummyMaterial::SeaSalt,
            }),
            instructions: None,
        }),
    )
    .await;
    assert_eq!(
        created["bot"]["picture"],
        serde_json::json!({ "engine": "gummy", "material": "sea_salt" })
    );
    let bot_id: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();

    let updated = command(
        &mut socket,
        Id::new(),
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            working_dir: None,
            clear_working_dir: false,
            description: None,
            clear_description: false,
            bot: bot_id,
            name: None,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,
            model: None,
            thinking: None,
            reset_model: false,
            reset_thinking: false,
            picture: Some(neha::surface::BotPicture::Gummy {
                material: neha::surface::GummyMaterial::Amber,
            }),
            response_mode: None,
            manage_bots: None,
            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    let expected = serde_json::json!({
        "engine": "gummy",
        "material": "amber"
    });
    assert_eq!(updated["picture"], expected);

    let listed = command(&mut socket, Id::new(), CommandCall::BotList).await;
    let bot = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == created["bot"]["id"])
        .expect("Amber is listed");
    assert_eq!(bot["picture"], expected);

    let legacy_listed = command(&mut legacy_socket, Id::new(), CommandCall::BotList).await;
    let legacy_bot = legacy_listed
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == created["bot"]["id"])
        .expect("Amber is listed for legacy client");
    assert_eq!(
        legacy_bot["picture"],
        serde_json::json!({"engine": "dice", "colour": "orange", "value": 1})
    );

    legacy_socket.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}
