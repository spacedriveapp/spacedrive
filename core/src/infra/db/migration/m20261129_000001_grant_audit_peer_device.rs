//! The paired device behind a grant audit row.
//!
//! A request a paired device sends over remote ops is recorded with that
//! device's id, so a write from a peer is told apart from a local one. The
//! column is nullable: local requests and rows written before it leave it
//! empty.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
	async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
		manager
			.alter_table(
				Table::alter()
					.table(GrantAudit::Table)
					.add_column(ColumnDef::new(GrantAudit::PeerDevice).uuid())
					.to_owned(),
			)
			.await
	}

	async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
		manager
			.alter_table(
				Table::alter()
					.table(GrantAudit::Table)
					.drop_column(GrantAudit::PeerDevice)
					.to_owned(),
			)
			.await
	}
}

#[derive(DeriveIden)]
enum GrantAudit {
	Table,
	PeerDevice,
}
