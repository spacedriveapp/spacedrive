//! Registered clients, the roots their owner approved, and consent prompts.
//!
//! A client is a program, such as an agent harness, that presents its own
//! credential on the daemon socket. Only the credential's SHA-256 is kept.
//! A root is approved per client and exact path, and covers what is beneath
//! it. A prompt holds the roots one request asked for until the owner
//! decides each of them or it expires.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
	async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
		manager
			.create_table(
				Table::create()
					.table(Client::Table)
					.if_not_exists()
					.col(
						ColumnDef::new(Client::Id)
							.integer()
							.not_null()
							.auto_increment()
							.primary_key(),
					)
					.col(ColumnDef::new(Client::Uuid).uuid().not_null().unique_key())
					.col(
						ColumnDef::new(Client::Name)
							.string()
							.not_null()
							.unique_key(),
					)
					.col(ColumnDef::new(Client::Harness).string())
					.col(
						ColumnDef::new(Client::TokenHash)
							.string()
							.not_null()
							.unique_key(),
					)
					.col(ColumnDef::new(Client::RegisteredVia).string().not_null())
					.col(
						ColumnDef::new(Client::CreatedAt)
							.timestamp_with_time_zone()
							.not_null(),
					)
					.col(ColumnDef::new(Client::LastSeenAt).timestamp_with_time_zone())
					.col(ColumnDef::new(Client::RevokedAt).timestamp_with_time_zone())
					.to_owned(),
			)
			.await?;

		manager
			.create_table(
				Table::create()
					.table(ClientRoot::Table)
					.if_not_exists()
					.col(
						ColumnDef::new(ClientRoot::Id)
							.integer()
							.not_null()
							.auto_increment()
							.primary_key(),
					)
					.col(ColumnDef::new(ClientRoot::ClientId).uuid().not_null())
					.col(ColumnDef::new(ClientRoot::Path).string().not_null())
					.col(ColumnDef::new(ClientRoot::MaxMode).string().not_null())
					.col(
						ColumnDef::new(ClientRoot::AllowCloud)
							.boolean()
							.not_null()
							.default(false),
					)
					.col(ColumnDef::new(ClientRoot::Source).string().not_null())
					.col(
						ColumnDef::new(ClientRoot::GrantedAt)
							.timestamp_with_time_zone()
							.not_null(),
					)
					.col(ColumnDef::new(ClientRoot::RevokedAt).timestamp_with_time_zone())
					.to_owned(),
			)
			.await?;
		manager
			.create_index(
				Index::create()
					.name("idx_client_root_client")
					.table(ClientRoot::Table)
					.col(ClientRoot::ClientId)
					.to_owned(),
			)
			.await?;

		manager
			.create_table(
				Table::create()
					.table(ConsentPrompt::Table)
					.if_not_exists()
					.col(
						ColumnDef::new(ConsentPrompt::Id)
							.integer()
							.not_null()
							.auto_increment()
							.primary_key(),
					)
					.col(
						ColumnDef::new(ConsentPrompt::Uuid)
							.uuid()
							.not_null()
							.unique_key(),
					)
					.col(ColumnDef::new(ConsentPrompt::ClientId).uuid().not_null())
					.col(ColumnDef::new(ConsentPrompt::Roots).text().not_null())
					.col(ColumnDef::new(ConsentPrompt::State).string().not_null())
					.col(
						ColumnDef::new(ConsentPrompt::CreatedAt)
							.timestamp_with_time_zone()
							.not_null(),
					)
					.col(
						ColumnDef::new(ConsentPrompt::ExpiresAt)
							.timestamp_with_time_zone()
							.not_null(),
					)
					.col(ColumnDef::new(ConsentPrompt::DecidedAt).timestamp_with_time_zone())
					.to_owned(),
			)
			.await?;
		manager
			.create_index(
				Index::create()
					.name("idx_consent_prompt_client")
					.table(ConsentPrompt::Table)
					.col(ConsentPrompt::ClientId)
					.to_owned(),
			)
			.await
	}

	async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
		manager
			.drop_table(Table::drop().table(ConsentPrompt::Table).to_owned())
			.await?;
		manager
			.drop_table(Table::drop().table(ClientRoot::Table).to_owned())
			.await?;
		manager
			.drop_table(Table::drop().table(Client::Table).to_owned())
			.await
	}
}

#[derive(DeriveIden)]
enum Client {
	Table,
	Id,
	Uuid,
	Name,
	Harness,
	TokenHash,
	RegisteredVia,
	CreatedAt,
	LastSeenAt,
	RevokedAt,
}

#[derive(DeriveIden)]
enum ClientRoot {
	Table,
	Id,
	ClientId,
	Path,
	MaxMode,
	AllowCloud,
	Source,
	GrantedAt,
	RevokedAt,
}

#[derive(DeriveIden)]
enum ConsentPrompt {
	Table,
	Id,
	Uuid,
	ClientId,
	Roots,
	State,
	CreatedAt,
	ExpiresAt,
	DecidedAt,
}
