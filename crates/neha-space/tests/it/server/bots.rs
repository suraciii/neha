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
async fn a_bot_created_without_a_picture_gets_a_persisted_d20() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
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
        serde_json::json!("dice"),
        "the Space defaults to the dice engine: {picture}"
    );
    let value = picture["value"].as_u64().expect("a stored d20 result");
    assert!((1..=20).contains(&value), "the Space rolls a face: {value}");
    assert!(
        picture["colour"].is_string(),
        "the Space stores a colour: {picture}"
    );

    let listed = command(&mut socket, Id::new(), CommandCall::BotList).await;
    let scout = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["id"] == created["bot"]["id"])
        .expect("Scout is listed");
    assert_eq!(scout["picture"], *picture, "the result survives the list");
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
